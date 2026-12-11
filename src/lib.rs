pub mod cleaners;
pub mod cli;
pub mod command_timing;
pub mod discovery;
pub mod domain;
pub mod logging_init;
pub mod mover_plan;
pub mod paths;
pub mod terminal;
pub mod ui;
#[cfg(windows)]
mod windows_startup;

use crate::cli::Cli;
use crate::cli::log_format::LogFormat;
use jiff::Timestamp;
use jiff::ZonedDateTime;
use jiff::tz::TimeZone;
use std::io::IsTerminal;
use std::io::{self};
use teamy_cancellation::CtrlCHandler;

/// Version string combining package version, git repository metadata, and build time.
fn version() -> String {
    let built_at = option_env!("BUILD_TIMESTAMP_UNIX")
        .and_then(|value| value.parse::<i64>().ok())
        .and_then(|timestamp| Timestamp::from_second(timestamp).ok())
        .map_or_else(
            || "unknown build time".to_string(),
            |timestamp| {
                ZonedDateTime::new(timestamp, TimeZone::system())
                    .strftime("%Y-%m-%d %H:%M:%S %Z")
                    .to_string()
            },
        );

    format!(
        "{} (repo {}, branch {}, rev {}, worktree {}, built {})",
        env!("CARGO_PKG_VERSION"),
        env!("GIT_REPOSITORY_URL"),
        env!("GIT_BRANCH"),
        env!("GIT_REVISION"),
        env!("GIT_WORKTREE_STATUS"),
        built_at,
    )
}

/// Entrypoint for the program.
///
/// # Errors
///
/// This function will return an error if `color_eyre` installation, CLI parsing, logging initialization, command execution, or command output rendering fails.
///
/// # Panics
///
/// Panics if the CLI schema is invalid (should never happen with correct code).
pub fn main() -> eyre::Result<()> {
    color_eyre::install()?;

    #[cfg(windows)]
    {
        let _ = windows_startup::enable_ansi_support();
        windows_startup::warn_if_utf8_not_enabled();
    };

    let version = version();

    let cli: Cli = figue::Driver::new(
        figue::builder::<Cli>()
            .expect("schema should be valid")
            .cli(move |cli| cli.args_os(std::env::args_os().skip(1)).strict())
            .help(move |help| {
                help.version(version)
                    .include_implementation_source_file(true)
                    .include_implementation_github_url("TeamDman/teamy-clean", env!("GIT_REVISION"))
            })
            .build(),
    )
    .run()
    .unwrap();

    // Suppress direct `^C` stderr printing when stderr uses NDJSON or an interactive inline UI
    // so signal output never corrupts structured diagnostics or raw-mode screens.
    let suppress_direct_ctrl_c = cli.global_args.log_format == LogFormat::Ndjson
        || (io::stdin().is_terminal() && io::stderr().is_terminal());
    let cancellation_token = CtrlCHandler {
        should_eprintln_on_ctrl_c: !suppress_direct_ctrl_c,
        ..CtrlCHandler::default()
    }
    .install()?;

    let _stop_after_duration_thread = cli
        .global_args
        .stop_after
        .start_stop_after_duration_thread(cancellation_token.clone())?;

    let terminal_logging =
        logging_init::init_logging(&cli.global_args, cancellation_token.clone())?;

    let requested_output_format = cli.global_args.output_format;
    cancellation_token.with_scope(|cancellation| {
        let output = cli.invoke(&terminal_logging, &cancellation)?;
        cancellation.bail_if_cancelled()?;
        let stdout = io::stdout();
        let output_is_terminal = stdout.is_terminal();
        output.emit_to(
            &mut stdout.lock(),
            requested_output_format,
            output_is_terminal,
            &cancellation,
        )?;
        cancellation.bail_if_cancelled()?;
        Ok(())
    })
}
