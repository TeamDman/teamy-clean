use super::drive_letter::DriveLetter;
use jiff::Timestamp;
use jiff::ZonedDateTime;
use jiff::tz::TimeZone;
use std::path::Path;
use std::path::PathBuf;
use std::process;

/// Where (and whether) `teamy-clean` writes a `teamy-mover` `DeletePlanV2` JSON artifact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanDestination {
    /// Caller passed an explicit `--plan-file <path>`; always write there.
    Explicit(PathBuf),
    /// Caller omitted `--plan-file`; write a timestamped plan under the application cache
    /// directory when at least one cleanable target is found.
    CacheDefault(PathBuf),
    /// Caller passed `--no-plan`; pure read-only scan without writing any plan file.
    Disabled,
}

impl PlanDestination {
    /// Build a collision-resistant timestamped default plan path under `<cache_dir>/plans/`.
    #[must_use]
    pub fn cache_default_for_cargo(
        cache_dir: &Path,
        drives: &[DriveLetter],
        paths: &[PathBuf],
    ) -> Self {
        let now = ZonedDateTime::new(Timestamp::now(), TimeZone::system());
        let stamp = format!(
            "{:04}{:02}{:02}-{:02}{:02}{:02}",
            now.year(),
            now.month(),
            now.day(),
            now.hour(),
            now.minute(),
            now.second()
        );
        let scope_slug = cargo_scope_slug(drives, paths);
        let file_name = format!("cargo-{scope_slug}-{stamp}-{}.plan.json", process::id());
        Self::CacheDefault(cache_dir.join("plans").join(file_name))
    }

    /// Return the path to write for this run, skipping auto-generated cache files when nothing
    /// cleanable was found.
    #[must_use]
    pub fn path_to_write(&self, has_cleanable_targets: bool) -> Option<&Path> {
        match self {
            Self::Explicit(path) => Some(path.as_path()),
            Self::CacheDefault(path) => has_cleanable_targets.then_some(path.as_path()),
            Self::Disabled => None,
        }
    }
}

fn cargo_scope_slug(drives: &[DriveLetter], paths: &[PathBuf]) -> String {
    let drive_part = if drives.is_empty() {
        None
    } else {
        let letters: String = drives
            .iter()
            .map(|d| d.as_char().to_ascii_lowercase())
            .collect();
        Some(format!("drive-{letters}"))
    };

    let path_part = if paths.is_empty() {
        None
    } else if paths.len() == 1 {
        let raw_name = paths[0]
            .file_name()
            .map_or_default(|name| name.to_string_lossy().into_owned());
        let sanitized: String = raw_name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .take(32)
            .collect();
        let trimmed = sanitized.trim_matches('-');
        if trimmed.is_empty() {
            Some("path".to_string())
        } else {
            Some(trimmed.to_string())
        }
    } else {
        Some(format!("{}paths", paths.len()))
    };

    match (drive_part, path_part) {
        (Some(d), Some(p)) => format!("{d}-{p}"),
        (Some(d), None) => d,
        (None, Some(p)) => p,
        (None, None) => "scan".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_default_places_timestamped_plan_under_plans_subdir() {
        let cache = Path::new("cache-root");
        let drives = [DriveLetter::parse("G").unwrap()];
        let dest = PlanDestination::cache_default_for_cargo(cache, &drives, &[]);

        assert_eq!(dest.path_to_write(false), None);
        let path = dest.path_to_write(true).unwrap();
        assert_eq!(
            path.parent(),
            Some(Path::new("cache-root").join("plans").as_path())
        );
        let name = path.file_name().unwrap().to_string_lossy();
        assert!(
            name.starts_with("cargo-drive-g-"),
            "unexpected name: {name}"
        );
        assert!(name.ends_with(".plan.json"), "unexpected name: {name}");
    }

    #[test]
    fn explicit_writes_even_when_empty_and_disabled_never_writes() {
        let explicit = PlanDestination::Explicit(PathBuf::from("out.plan.json"));
        assert_eq!(
            explicit.path_to_write(false),
            Some(Path::new("out.plan.json"))
        );
        assert_eq!(
            explicit.path_to_write(true),
            Some(Path::new("out.plan.json"))
        );

        assert_eq!(PlanDestination::Disabled.path_to_write(false), None);
        assert_eq!(PlanDestination::Disabled.path_to_write(true), None);
    }
}
