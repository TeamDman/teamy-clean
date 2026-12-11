use super::cargo_clean_text_format::write_cargo_clean_report_text;
use crate::cli::output::CliOutput;
use crate::domain::CargoCleanRequest;
use crate::domain::CargoCleanScope;
use crate::domain::DeleteMode;
use crate::domain::DriveLetter;
use crate::logging_init::TerminalLoggingHandle;
use crate::ui::run_cargo_clean_with_inline_ui;
use arbitrary::Arbitrary;
use eyre::Result;
use eyre::bail;
use facet::Facet;
use figue::{self as args};
use std::path::PathBuf;
use teamy_cancellation::CancellationScope;

/// Discover, validate, size, and plan cleanup of Cargo target directories.
///
/// Inspects only recognized Cargo-toolchain and rust-analyzer artifacts inside each `target/`
/// directory, preserving unrelated files or scratch folders and emitting a reviewable
/// `teamy-mover` `DeletePlanV2` when `--plan-file` is supplied.
#[derive(Facet, Arbitrary, Debug, PartialEq)]
#[facet(rename_all = "kebab-case")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "CLI command schema exposes independent boolean flags directly"
)]
pub struct CargoArgs {
    /// Windows drive letter(s) to query via `teamy-mft` (repeatable, e.g. `--drive G`).
    #[facet(args::named, default)]
    pub drive: Vec<String>,

    /// Explicit directory root(s) to walk directly without `teamy-mft` (repeatable).
    #[facet(args::named, default)]
    pub path: Vec<String>,

    /// Optional destination path for the generated `teamy-mover` `DeletePlanV2` JSON file.
    #[facet(args::named)]
    #[arbitrary(default)]
    pub plan_file: Option<String>,

    /// Deletion mode written into the generated plan (`permanent` by default, or `recycle-bin`).
    #[facet(args::named, default)]
    pub mode: DeleteMode,

    /// Which Cargo artifacts inside each `target/` directory to clean (`all`, `doc`, or `profile`).
    #[facet(args::named, default)]
    pub scope: CargoCleanScope,

    /// Profile name to clean when `--scope profile` is selected (e.g. `debug`, `release`, `dev`).
    #[facet(args::named)]
    #[arbitrary(default)]
    pub profile: Option<String>,

    /// Also include standalone Cargo target directories that have no sibling `Cargo.toml`.
    #[facet(args::named, default)]
    pub include_standalone: bool,

    /// Include targets even when `.cargo-lock` / `.cargo-build-lock` / `.cargo-artifact-lock` is held.
    #[facet(args::named, default)]
    pub include_active_locks: bool,

    /// Do not include rust-analyzer ecosystem directories (`flycheck*`, `rust-analyzer`, `rls`).
    #[facet(args::named, default)]
    pub no_ecosystem: bool,

    /// Case-insensitive path substrings to exclude (repeatable).
    #[facet(args::named, default)]
    pub exclude: Vec<String>,

    /// Minimum deduplicated reclaimable bytes required for a target to be included.
    #[facet(args::named, default)]
    pub min_size: u64,

    /// Overwrite an existing `--plan-file` instead of refusing.
    #[facet(args::named, default)]
    pub force: bool,

    /// Pass `--daemon` to `teamy-mft query` to include the live USN overlay.
    #[facet(args::named, default)]
    pub use_mft_daemon: bool,

    /// Optional `teamy-mft` rule profile passed via `--profile <name>`.
    #[facet(args::named)]
    #[arbitrary(default)]
    pub mft_profile: Option<String>,

    /// Disable the inline Ratatui progress UI on stderr and use plain tracing output.
    #[facet(args::named, default)]
    pub no_ui: bool,
}

impl CargoArgs {
    /// Validate CLI syntax into a typed [`CargoCleanRequest`].
    ///
    /// # Errors
    /// Returns an error if no scope (`--drive` or `--path`) is given, a drive letter is invalid,
    /// or `--scope profile` is used without `--profile`.
    pub fn into_request(self) -> Result<CargoCleanRequest> {
        let mut drives = Vec::with_capacity(self.drive.len());
        for raw in &self.drive {
            let drive = DriveLetter::parse(raw)?;
            if !drives.contains(&drive) {
                drives.push(drive);
            }
        }
        let paths: Vec<PathBuf> = self.path.into_iter().map(PathBuf::from).collect();
        if drives.is_empty() && paths.is_empty() {
            bail!("specify at least one `--drive <letter>` or `--path <dir>`");
        }
        if self.scope == CargoCleanScope::Profile
            && self.profile.as_deref().is_none_or(str::is_empty)
        {
            bail!("`--scope profile` requires `--profile <name>`");
        }

        Ok(CargoCleanRequest {
            drives,
            paths,
            scope: self.scope,
            profile: self.profile,
            include_standalone: self.include_standalone,
            include_active_locks: self.include_active_locks,
            include_ecosystem: !self.no_ecosystem,
            exclude_substrings: self.exclude,
            min_size_bytes: self.min_size,
            plan_file: self.plan_file.map(PathBuf::from),
            mode: self.mode,
            force_overwrite_plan: self.force,
            use_mft_daemon: self.use_mft_daemon,
            mft_profile: self.mft_profile,
            mft_binary_override: None,
            no_ui: self.no_ui,
        })
    }

    /// Execute the `teamy-clean cargo` command.
    ///
    /// # Errors
    /// Returns an error if request validation, discovery, sizing, UI teardown, or plan writing fails.
    pub async fn invoke(
        self,
        terminal_logging: &TerminalLoggingHandle,
        cancellation: &CancellationScope,
    ) -> Result<CliOutput> {
        let request = self.into_request()?;
        let report =
            run_cargo_clean_with_inline_ui(&request, terminal_logging, cancellation).await?;
        Ok(CliOutput::facet_with_text(
            report,
            write_cargo_clean_report_text,
        ))
    }
}
