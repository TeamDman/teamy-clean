use crate::discovery::is_reparse_point;
use std::fs;
use std::path::Path;
use std::path::PathBuf;

/// Lock filenames used by Cargo (`rust-lang/cargo` `63f1979e`, `src/compiler/layout.rs:177,198,209`).
const CARGO_LOCK_FILENAMES: &[&str] = &[".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"];

/// Result of non-blocking probe for active Cargo or rust-analyzer build locks inside `target/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActiveBuildLockStatus {
    Unlocked,
    Locked { lock_file: PathBuf },
}

/// Probe `target_dir` and its immediate profile / cross-compile profile subdirectories for an
/// actively held Cargo lock file without blocking.
#[must_use]
pub fn probe_active_cargo_locks(target_dir: &Path) -> ActiveBuildLockStatus {
    if let Some(locked) = probe_locks_in_dir(target_dir) {
        return ActiveBuildLockStatus::Locked { lock_file: locked };
    }

    let Ok(entries) = fs::read_dir(target_dir) else {
        return ActiveBuildLockStatus::Unlocked;
    };
    for entry in entries.flatten() {
        let child = entry.path();
        let Ok(meta) = fs::symlink_metadata(&child) else {
            continue;
        };
        if meta.file_type().is_symlink() || is_reparse_point(&meta) || !meta.is_dir() {
            continue;
        }
        if let Some(locked) = probe_locks_in_dir(&child) {
            return ActiveBuildLockStatus::Locked { lock_file: locked };
        }
        // Check one more level for cross-compile `<triple>/<profile>/.cargo-*lock`.
        if let Ok(nested_entries) = fs::read_dir(&child) {
            for nested in nested_entries.flatten() {
                let nested_path = nested.path();
                let Ok(nested_meta) = fs::symlink_metadata(&nested_path) else {
                    continue;
                };
                if nested_meta.file_type().is_symlink()
                    || is_reparse_point(&nested_meta)
                    || !nested_meta.is_dir()
                {
                    continue;
                }
                if let Some(locked) = probe_locks_in_dir(&nested_path) {
                    return ActiveBuildLockStatus::Locked { lock_file: locked };
                }
            }
        }
    }

    ActiveBuildLockStatus::Unlocked
}

fn probe_locks_in_dir(dir: &Path) -> Option<PathBuf> {
    for lock_name in CARGO_LOCK_FILENAMES {
        let lock_path = dir.join(lock_name);
        if lock_path.is_file() && is_file_exclusively_or_shared_locked(&lock_path) {
            return Some(lock_path);
        }
    }
    None
}

#[cfg(windows)]
fn is_file_exclusively_or_shared_locked(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::ERROR_LOCK_VIOLATION;
    use windows::Win32::Foundation::ERROR_SHARING_VIOLATION;
    use windows::Win32::Foundation::GENERIC_READ;
    use windows::Win32::Foundation::GENERIC_WRITE;
    use windows::Win32::Foundation::GetLastError;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::CreateFileW;
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
    use windows::Win32::Storage::FileSystem::FILE_SHARE_DELETE;
    use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
    use windows::Win32::Storage::FileSystem::FILE_SHARE_WRITE;
    use windows::Win32::Storage::FileSystem::LOCKFILE_EXCLUSIVE_LOCK;
    use windows::Win32::Storage::FileSystem::LOCKFILE_FAIL_IMMEDIATELY;
    use windows::Win32::Storage::FileSystem::LockFileEx;
    use windows::Win32::Storage::FileSystem::OPEN_EXISTING;
    use windows::Win32::Storage::FileSystem::UnlockFileEx;
    use windows::Win32::System::IO::OVERLAPPED;
    use windows::core::Owned;
    use windows::core::PCWSTR;

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: `wide` is a valid null-terminated UTF-16 path for the duration of `CreateFileW`.
    let raw_handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    };
    let Ok(valid) = raw_handle else {
        // SAFETY: `GetLastError` reads the calling thread's Win32 error code immediately after failure.
        let last_error = unsafe { GetLastError() };
        return last_error == ERROR_SHARING_VIOLATION || last_error == ERROR_LOCK_VIOLATION;
    };
    // SAFETY: `CreateFileW` succeeded and returned a kernel file handle owned by us.
    let handle: Owned<HANDLE> = unsafe { Owned::new(valid) };

    let mut overlapped = OVERLAPPED::default();
    // SAFETY: `*handle` is a valid open file handle and `overlapped` is valid for this non-blocking call.
    let lock_res = unsafe {
        LockFileEx(
            *handle,
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            Some(0),
            1,
            0,
            &raw mut overlapped,
        )
    };
    if lock_res.is_ok() {
        let mut unlock_overlapped = OVERLAPPED::default();
        // SAFETY: `*handle` holds the lock we just acquired on byte range [0, 1).
        let _ = unsafe { UnlockFileEx(*handle, Some(0), 1, 0, &raw mut unlock_overlapped) };
        false
    } else {
        // SAFETY: `GetLastError` reads the Win32 error code from the failed `LockFileEx` call.
        let last_error = unsafe { GetLastError() };
        last_error == ERROR_LOCK_VIOLATION
    }
}

#[cfg(not(windows))]
fn is_file_exclusively_or_shared_locked(_path: &Path) -> bool {
    false
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use tempfile::TempDir;
    use windows::Win32::Foundation::GENERIC_READ;
    use windows::Win32::Foundation::GENERIC_WRITE;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::CreateFileW;
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
    use windows::Win32::Storage::FileSystem::FILE_SHARE_DELETE;
    use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
    use windows::Win32::Storage::FileSystem::FILE_SHARE_WRITE;
    use windows::Win32::Storage::FileSystem::LOCKFILE_EXCLUSIVE_LOCK;
    use windows::Win32::Storage::FileSystem::LOCKFILE_FAIL_IMMEDIATELY;
    use windows::Win32::Storage::FileSystem::LockFileEx;
    use windows::Win32::Storage::FileSystem::OPEN_EXISTING;
    use windows::Win32::System::IO::OVERLAPPED;
    use windows::core::Owned;
    use windows::core::PCWSTR;

    #[test]
    fn detects_active_cargo_lock_without_blocking() {
        let temp = TempDir::new().unwrap();
        let target = temp.path().join("target");
        let debug_dir = target.join("debug");
        fs::create_dir_all(&debug_dir).unwrap();
        let lock_file = debug_dir.join(".cargo-lock");
        fs::write(&lock_file, b"").unwrap();

        assert_eq!(
            probe_active_cargo_locks(&target),
            ActiveBuildLockStatus::Unlocked
        );

        let wide: Vec<u16> = lock_file
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `wide` is null-terminated UTF-16 for `CreateFileW`.
        let raw = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .unwrap();
        // SAFETY: `CreateFileW` returned a valid owned handle.
        let held_handle: Owned<HANDLE> = unsafe { Owned::new(raw) };
        let mut overlapped = OVERLAPPED::default();
        // SAFETY: `*held_handle` is an open file handle.
        unsafe {
            LockFileEx(
                *held_handle,
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                Some(0),
                1,
                0,
                &raw mut overlapped,
            )
        }
        .unwrap();

        assert_eq!(
            probe_active_cargo_locks(&target),
            ActiveBuildLockStatus::Locked {
                lock_file: lock_file.clone()
            }
        );

        drop(held_handle);
        assert_eq!(
            probe_active_cargo_locks(&target),
            ActiveBuildLockStatus::Unlocked
        );
    }
}
