use super::delete_entry_v2::DeleteEntryV2;
use super::delete_plan_failure::DeletePlanFailure;
use super::delete_plan_summary::DeletePlanSummary;
use super::delete_root_spec::DeleteRootSpec;
use crate::domain::DeleteMode;
use eyre::Context;
use eyre::Result;
use eyre::bail;
use facet::Facet;
use std::fs;
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::process;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

pub const DELETE_PLAN_V2: u32 = 2;

/// Wire-compatible `teamy-mover` version 2 multi-root delete plan.
#[derive(Facet, Clone, Debug, PartialEq, Eq)]
#[facet(deny_unknown_fields)]
pub struct DeletePlanV2 {
    pub version: u32,
    pub created_at: String,
    #[facet(default)]
    pub producer: Option<String>,
    pub mode: DeleteMode,
    pub roots: Vec<DeleteRootSpec>,
    #[facet(default)]
    pub skipped_symlinks: Vec<String>,
    #[facet(default)]
    pub plan_errors: Vec<DeletePlanFailure>,
    pub summary: DeletePlanSummary,
    pub entries: Vec<DeleteEntryV2>,
}

impl DeletePlanV2 {
    /// Persist this delete plan atomically via a sibling temp file, `sync_all`, and rename.
    ///
    /// Refuses to overwrite an existing file unless `force_overwrite` is `true`.
    ///
    /// # Errors
    /// Returns an error if the destination already exists without `force_overwrite`, serialization
    /// fails, or writing/syncing/renaming the file fails.
    pub fn write_atomic(&self, destination: &Path, force_overwrite: bool) -> Result<()> {
        if destination.exists() && !force_overwrite {
            bail!(
                "refusing to overwrite existing plan file '{}' (pass `--force` to overwrite)",
                destination.display()
            );
        }
        if let Some(parent) = destination.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).with_context(|| {
                format!("failed to create plan directory '{}'", parent.display())
            })?;
        }
        let json = facet_json::to_string_pretty(self)
            .wrap_err("failed to serialize teamy-mover DeletePlanV2 JSON")?;
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |dur| dur.as_nanos());
        let file_name = destination.file_name().map_or_else(
            || "plan.json".to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let pending =
            destination.with_file_name(format!(".{file_name}.pending.{}.{nonce}", process::id()));

        let write_result = (|| -> Result<()> {
            let mut file = File::create(&pending).with_context(|| {
                format!("failed to create staging plan file '{}'", pending.display())
            })?;
            file.write_all(json.as_bytes())
                .wrap_err("failed to write DeletePlanV2 payload")?;
            file.write_all(b"\n")
                .wrap_err("failed to write trailing newline")?;
            file.sync_all()
                .wrap_err("failed to sync staging plan file")?;
            Ok(())
        })();

        if let Err(err) = write_result {
            let _ = fs::remove_file(&pending);
            return Err(err);
        }

        if destination.exists() && force_overwrite {
            fs::remove_file(destination).with_context(|| {
                format!(
                    "failed to replace existing plan file '{}'",
                    destination.display()
                )
            })?;
        }
        if let Err(err) = fs::rename(&pending, destination) {
            let _ = fs::remove_file(&pending);
            return Err(err).with_context(|| {
                format!(
                    "failed to move staging plan '{}' to '{}'",
                    pending.display(),
                    destination.display()
                )
            });
        }
        Ok(())
    }
}
