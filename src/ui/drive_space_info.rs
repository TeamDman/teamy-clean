use crate::domain::DriveLetter;

/// Snapshot of volume capacity and free space for one Windows drive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DriveSpaceInfo {
    pub drive: DriveLetter,
    pub total_bytes: u64,
    pub free_bytes: u64,
}

impl DriveSpaceInfo {
    /// Query current free and total bytes for `drive` via Win32 `GetDiskFreeSpaceExW`.
    #[cfg(windows)]
    #[must_use]
    pub fn query(drive: DriveLetter) -> Option<Self> {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        use windows::core::PCWSTR;

        let root = drive.root_path_string();
        let wide: Vec<u16> = std::ffi::OsStr::new(&root)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut free_available: u64 = 0;
        let mut total_bytes: u64 = 0;
        let mut total_free: u64 = 0;

        // SAFETY: `wide` is a valid null-terminated UTF-16 drive root path and output pointers are valid.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                PCWSTR(wide.as_ptr()),
                Some(&raw mut free_available),
                Some(&raw mut total_bytes),
                Some(&raw mut total_free),
            )
        };
        ok.is_ok().then_some(Self {
            drive,
            total_bytes,
            free_bytes: free_available,
        })
    }

    #[cfg(not(windows))]
    #[must_use]
    pub fn query(_drive: DriveLetter) -> Option<Self> {
        None
    }
}
