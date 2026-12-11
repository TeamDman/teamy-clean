use crate::cli::global_args::GlobalArgs;
use crate::cli::log_format::LogFormat;
use eyre::bail;
use jiff::ZonedDateTime;
use std::fs::File;
use std::io::Write;
use std::io::{self};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use teamy_cancellation::CancellationToken;
use teamy_tracing::capture::CaptureLayer;
use teamy_tracing::capture::LogBuffer;
use teamy_tracing::capture::format_record;
use tracing::debug;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::Registry;
use tracing_subscriber::fmt::writer::BoxMakeWriter;
use tracing_subscriber::prelude::*;
use tracing_subscriber::util::SubscriberInitExt;

/// Shared handle connecting the human stderr `CaptureLayer` to an active inline Ratatui viewport.
#[derive(Clone, Debug)]
pub struct TerminalLoggingHandle {
    buffer: LogBuffer,
    active: Arc<AtomicBool>,
    log_format: LogFormat,
}

impl TerminalLoggingHandle {
    #[must_use]
    pub fn inactive(log_format: LogFormat) -> Self {
        Self {
            buffer: LogBuffer::default(),
            active: Arc::new(AtomicBool::new(false)),
            log_format,
        }
    }

    pub fn set_active(&self, active: bool) {
        self.active.store(active, Ordering::Release);
    }

    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn log_format(&self) -> LogFormat {
        self.log_format
    }

    #[must_use]
    pub fn formatted_records_since(&self, cursor: &mut usize) -> Vec<String> {
        self.buffer.formatted_records_since(cursor)
    }

    pub fn acknowledge_through(&self, cursor: usize) {
        self.buffer.acknowledge_through(cursor);
    }

    /// Flush any remaining buffered records directly to `stderr` after the inline viewport has
    /// closed and normal console mode is restored.
    ///
    /// # Errors
    /// Returns an error if writing or flushing `stderr` fails.
    pub fn flush_remaining_to_stderr(&self, cursor: &mut usize) -> io::Result<()> {
        let mut through = *cursor;
        let pending = self.buffer.formatted_records_since(&mut through);
        if !pending.is_empty() {
            let mut stderr = io::stderr().lock();
            for record in &pending {
                writeln!(stderr, "{record}")?;
            }
            stderr.flush()?;
        }
        self.buffer.acknowledge_through(through);
        *cursor = through;
        Ok(())
    }
}

fn default_log_filter(global_args: &GlobalArgs) -> eyre::Result<EnvFilter> {
    if let Some(filter) = global_args.log_filter.as_ref() {
        if global_args.debug {
            bail!("cannot specify log filter with --debug");
        }
        return EnvFilter::builder().parse(filter).map_err(Into::into);
    }

    let own_level = if global_args.debug { "debug" } else { "info" };
    EnvFilter::builder()
        .parse(format!("warn,teamy_clean={own_level}"))
        .map_err(Into::into)
}

#[cfg(any(feature = "tracy", test))]
fn tracy_log_filter_directives() -> [&'static str; 7] {
    [
        "trace",
        "cranelift_codegen=warn",
        "cranelift_frontend=warn",
        "cranelift_jit=warn",
        "cranelift_native=warn",
        "regalloc2=warn",
        "wasmtime=warn",
    ]
}

#[expect(
    clippy::disallowed_macros,
    reason = "Logging initialization failed, so this bootstrap diagnostic cannot rely on the requested subscriber"
)]
fn report_logging_init_failure(error: &dyn std::fmt::Display) {
    eprintln!(
        "Failed to initialize tracing subscriber - are you running `cargo test`? If so, multiple test entrypoints may be running from the same process. https://github.com/tokio-rs/console/issues/505 : {error}"
    );
}

#[cfg(all(feature = "tracy", not(test)))]
fn tracy_log_filter() -> eyre::Result<EnvFilter> {
    EnvFilter::builder()
        .parse(tracy_log_filter_directives().join(","))
        .map_err(Into::into)
}

/// Initialize logging based on the provided configuration and return the terminal log-capture
/// handle so an inline Ratatui view can flush formatted records into scrollback above its viewport.
///
/// # Errors
///
/// This function will return an error if creating the log file or directories fails or if the log
/// filter directive is invalid.
///
/// # Panics
///
/// This function may panic if locking or cloning the log file handle fails.
pub fn init_logging(
    global_args: &GlobalArgs,
    cancellation_token: CancellationToken,
) -> eyre::Result<TerminalLoggingHandle> {
    let filter = default_log_filter(global_args)?;
    let handle = TerminalLoggingHandle::inactive(global_args.log_format);
    let subscriber = Registry::default();

    let subscriber = match global_args.log_format {
        LogFormat::Text => {
            let active_flag = Arc::clone(&handle.active);
            let human_layer = CaptureLayer::new(
                &handle.buffer,
                Arc::new(move || active_flag.load(Ordering::Acquire)),
                |record| {
                    let formatted = format_record(record);
                    let mut stderr = io::stderr().lock();
                    let _ = writeln!(stderr, "{formatted}");
                },
            )
            .with_filter(filter);
            subscriber.with(Some(human_layer)).with(None)
        }
        LogFormat::Ndjson => {
            let diagnostics = teamy_tracing::Diagnostics::default();
            let ndjson_layer = teamy_tracing::json_layer(io::stderr, diagnostics.clone())
                .event_format(
                    teamy_tracing::FacetJson::default()
                        .with_diagnostics(diagnostics)
                        .with_file(cfg!(debug_assertions))
                        .with_target(true)
                        .with_line_number(cfg!(debug_assertions)),
                )
                .with_filter(filter);
            subscriber.with(None).with(Some(ndjson_layer))
        }
    };

    let subscriber = subscriber.with(
        global_args
            .stop_after
            .stop_after_span_layer(cancellation_token),
    );
    let subscriber = subscriber.with(tracing_error::ErrorLayer::default());

    let json_log_path = match global_args.log_file.as_ref() {
        None => None,
        Some(path) if std::path::PathBuf::from(path).is_dir() => {
            let timestamp = ZonedDateTime::now().strftime("%Y-%m-%d_%H-%M-%S");
            let filename = format!("log_{timestamp}.ndjson");
            Some(std::path::PathBuf::from(path).join(filename))
        }
        Some(path) => Some(std::path::PathBuf::from(path)),
    };
    let json_layer = if let Some(ref json_log_path) = json_log_path {
        if let Some(parent) = json_log_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = File::create(json_log_path)?;
        let file = Arc::new(Mutex::new(file));
        let json_writer = BoxMakeWriter::new(move || {
            file.lock()
                .expect("failed to lock json log file")
                .try_clone()
                .expect("failed to clone json log file handle")
        });

        let diagnostics = teamy_tracing::Diagnostics::default();
        let json_layer = teamy_tracing::json_layer(json_writer, diagnostics.clone())
            .event_format(
                teamy_tracing::FacetJson::default()
                    .with_diagnostics(diagnostics)
                    .with_file(true)
                    .with_target(false)
                    .with_line_number(true),
            )
            .with_filter(default_log_filter(global_args)?);
        Some(json_layer)
    } else {
        None
    };
    let subscriber = subscriber.with(json_layer);

    #[cfg(all(feature = "tracy", not(test)))]
    let subscriber =
        subscriber.with(tracing_tracy::TracyLayer::default().with_filter(tracy_log_filter()?));

    if let Err(error) = subscriber.try_init() {
        report_logging_init_failure(&error);
        return Ok(handle);
    }

    #[cfg(all(feature = "tracy", not(test)))]
    tracing::info!(
        "Tracy profiling layer added, memory usage will increase until a client is connected"
    );

    debug!(
        ?json_log_path,
        debug = global_args.debug,
        log_format = ?global_args.log_format,
        "Tracing initialized"
    );
    Ok(handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_log_filter_does_not_change_tracy_trace_filter() {
        let global_args = GlobalArgs {
            log_filter: Some(String::from("error")),
            ..GlobalArgs::default()
        };

        default_log_filter(&global_args).expect("human log filter should parse");
        assert_eq!(tracy_log_filter_directives()[0], "trace");
    }
}
