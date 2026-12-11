use super::drive_space_info::DriveSpaceInfo;
use super::inline_clean_state::InlineCleanState;
use crate::cleaners::cargo::CleanProgressEvent;
use crate::cleaners::cargo::run_cargo_clean_plan;
use crate::cli::log_format::LogFormat;
use crate::domain::CargoCleanReport;
use crate::domain::CargoCleanRequest;
use crate::logging_init::TerminalLoggingHandle;
use crate::terminal::InlineTerminal;
use crossterm::event::Event;
use crossterm::event::KeyCode;
use crossterm::event::KeyEventKind;
use crossterm::event::KeyModifiers;
use crossterm::event::{self};
use eyre::Result;
use std::io::BufWriter;
use std::io::IsTerminal;
use std::io::{self};
use std::time::Duration;
use std::time::Instant;
use teamy_cancellation::CancellationScope;
use tokio::sync::mpsc;
use tokio::time::MissedTickBehavior;

const INLINE_VIEWPORT_HEIGHT: u16 = 8;
const UI_TICK_INTERVAL: Duration = Duration::from_millis(60);

/// Run `teamy-clean cargo` with an inline Ratatui progress UI on `stderr` (with native-wrapping
/// tracing scrollback above it) when `stderr` and `stdin` are interactive and `--log-format text`
/// is active; otherwise fall back cleanly to ordinary non-interactive tracing output.
///
/// # Errors
/// Returns an error if the underlying clean planner fails or terminal restoration fails.
pub async fn run_cargo_clean_with_inline_ui(
    request: &CargoCleanRequest,
    terminal_logging: &TerminalLoggingHandle,
    cancellation: &CancellationScope,
) -> Result<CargoCleanReport> {
    let interactive = !request.no_ui
        && terminal_logging.log_format() == LogFormat::Text
        && io::stdin().is_terminal()
        && io::stderr().is_terminal();

    if !interactive {
        return run_cargo_clean_plan(request, None, cancellation).await;
    }

    let drive_space: Vec<DriveSpaceInfo> = request
        .drives
        .iter()
        .copied()
        .filter_map(DriveSpaceInfo::query)
        .collect();
    let mut state = InlineCleanState::new(drive_space);
    let started = Instant::now();

    let rows = crossterm::terminal::size().map_or(INLINE_VIEWPORT_HEIGHT, |(_, rows)| rows);
    let height = rows.clamp(1, INLINE_VIEWPORT_HEIGHT);

    // Activate log buffering BEFORE opening raw mode so no tracing record writes straight to
    // stderr while the inline viewport owns the screen.
    terminal_logging.set_active(true);
    let mut terminal = match InlineTerminal::open(BufWriter::new(io::stderr()), height) {
        Ok(terminal) => terminal,
        Err(err) => {
            terminal_logging.set_active(false);
            let mut cursor = 0;
            let _ = terminal_logging.flush_remaining_to_stderr(&mut cursor);
            tracing::warn!(
                error = %err,
                "Failed to open inline stderr terminal; falling back to plain logging"
            );
            return run_cargo_clean_plan(request, None, cancellation).await;
        }
    };

    let (progress_tx, mut progress_rx) = mpsc::channel::<CleanProgressEvent>(256);
    let worker_request = request.clone();
    let worker_scope = cancellation.clone();
    let mut worker_handle = tokio::spawn(async move {
        run_cargo_clean_plan(&worker_request, Some(progress_tx), &worker_scope).await
    });

    let mut log_cursor: usize = 0;
    let mut ticks = tokio::time::interval(UI_TICK_INTERVAL);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);

    let worker_result: Result<CargoCleanReport> = loop {
        tokio::select! {
            joined = &mut worker_handle => {
                // Drain any buffered progress events emitted just before worker completion.
                while let Ok(ev) = progress_rx.try_recv() {
                    state.apply_event(ev);
                }
                state.elapsed = started.elapsed();
                break joined
                    .map_err(|err| eyre::eyre!("cargo clean worker task panicked: {err}"))
                    .and_then(|inner| inner);
            }
            _ = ticks.tick() => {
                // Nonblocking key polling avoids racing inline cursor-position queries with an
                // asynchronous EventStream reader (see Cloud Terrastodon `ollama_interactive_chat`).
                for _ in 0..32 {
                    match event::poll(Duration::ZERO) {
                        Ok(true) => {
                            if let Ok(Event::Key(key)) = event::read()
                                && key.kind == KeyEventKind::Press
                            {
                                let is_ctrl_c = key.code == KeyCode::Char('c')
                                    && key.modifiers.contains(KeyModifiers::CONTROL);
                                if is_ctrl_c || key.code == KeyCode::Char('q') {
                                    cancellation.request_cancel("Cancelled from inline UI");
                                }
                            }
                        }
                        Ok(false) | Err(_) => break,
                    }
                }

                while let Ok(ev) = progress_rx.try_recv() {
                    state.apply_event(ev);
                }
                state.elapsed = started.elapsed();

                flush_logs_above_viewport(&mut terminal, terminal_logging, &mut log_cursor)?;
                if let Some(active) = terminal.terminal_mut() {
                    active.draw(|frame| state.render(frame))?;
                }
            }
        }
    };

    // Always flush final logs, close and restore raw mode, and re-enable direct stderr logging
    // before returning either the typed report (for stdout) or an error.
    let final_flush = flush_logs_above_viewport(&mut terminal, terminal_logging, &mut log_cursor);
    let restored = terminal.close();
    terminal_logging.set_active(false);
    let post_close_flush = terminal_logging.flush_remaining_to_stderr(&mut log_cursor);

    let report = worker_result?;
    final_flush?;
    restored?;
    post_close_flush?;
    Ok(report)
}

fn flush_logs_above_viewport<W: io::Write>(
    terminal: &mut InlineTerminal<W>,
    terminal_logging: &TerminalLoggingHandle,
    cursor: &mut usize,
) -> io::Result<()> {
    let mut through = *cursor;
    let pending = terminal_logging.formatted_records_since(&mut through);
    if !pending.is_empty() {
        terminal.print_logs(&pending)?;
    }
    terminal_logging.acknowledge_through(through);
    *cursor = through;
    Ok(())
}
