pub mod cache;
pub mod cargo;
pub mod facet_shape;
pub mod global_args;
pub mod home;
pub mod log_format;
pub mod output;

use crate::cli::cache::CacheArgs;
use crate::cli::cargo::CargoArgs;
use crate::cli::global_args::GlobalArgs;
use crate::cli::home::HomeArgs;
use crate::cli::output::CliOutput;
use crate::logging_init::TerminalLoggingHandle;
use arbitrary::Arbitrary;
use eyre::Context;
use facet::Facet;
use figue::FigueBuiltins;
use figue::{self as args};
use teamy_cancellation::CancellationScope;

/// Discover and size cleanable build artifacts and emit reviewable `teamy-mover` delete plans.
///
/// Environment variables:
/// - `TEAMY_CLEAN_HOME_DIR` overrides the resolved application home directory.
/// - `TEAMY_CLEAN_CACHE_DIR` overrides the resolved cache directory.
#[derive(Facet, Arbitrary, Debug)]
pub struct Cli {
    /// Global arguments (`debug`, `log_filter`, `log_format`, `log_file`, `output_format`, `stop_after`).
    #[facet(flatten)]
    pub global_args: GlobalArgs,

    /// Standard CLI options (help, version, completions).
    #[facet(flatten)]
    #[arbitrary(default)]
    pub builtins: FigueBuiltins,

    /// The command to run.
    #[facet(args::subcommand)]
    pub command: Command,
}

impl Cli {
    /// # Errors
    ///
    /// This function will return an error if the tokio runtime cannot be built or if the command fails.
    pub fn invoke(
        self,
        terminal_logging: &TerminalLoggingHandle,
        cancellation: &CancellationScope,
    ) -> eyre::Result<CliOutput> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .wrap_err("Failed to build tokio runtime")?;
        runtime.block_on(cancellation.cancellable_scope(|cancellation| async move {
            self.command.invoke(terminal_logging, &cancellation).await
        }))
    }
}

/// Top-level `teamy-clean` commands.
#[derive(Facet, Arbitrary, Debug, PartialEq)]
#[repr(u8)]
pub enum Command {
    /// Discover, validate, size, and plan cleanup of Cargo target directories.
    Cargo(CargoArgs),
    /// Cache-related commands.
    Cache(CacheArgs),
    /// Home-related commands.
    Home(HomeArgs),
}

impl Command {
    /// # Errors
    ///
    /// This function will return an error if the subcommand fails.
    pub async fn invoke(
        self,
        terminal_logging: &TerminalLoggingHandle,
        cancellation: &CancellationScope,
    ) -> eyre::Result<CliOutput> {
        match self {
            Command::Cargo(args) => args.invoke(terminal_logging, cancellation).await,
            Command::Cache(args) => args.invoke(),
            Command::Home(args) => args.invoke(),
        }
    }
}
