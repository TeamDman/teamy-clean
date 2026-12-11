use super::escape_terminal_text;
use crossterm::terminal::disable_raw_mode;
use crossterm::terminal::enable_raw_mode;
use ratatui::Terminal;
use ratatui::TerminalOptions;
use ratatui::Viewport;
use ratatui::backend::Backend;
use ratatui::backend::CrosstermBackend;
use ratatui::widgets::Paragraph;
use ratatui::widgets::Widget;
use std::io::Write;
use std::io::{self};
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use unicode_width::UnicodeWidthChar;

static TERMINAL_OWNED: AtomicBool = AtomicBool::new(false);

/// Insert one escaped, width-limited line above an inline viewport.
/// # Errors
/// Returns the terminal backend error when insertion fails.
pub fn print_above<B: Backend>(terminal: &mut Terminal<B>, text: &str) -> Result<(), B::Error> {
    let width = usize::from(terminal.size()?.width);
    let text = escape_terminal_text(text)
        .replace('\n', " ⏎ ")
        .replace('\t', " ");
    let mut line = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let cells = ch.width().unwrap_or(0);
        if used.saturating_add(cells) >= width {
            if width > 0 {
                line.push('…');
            }
            break;
        }
        used += cells;
        line.push(ch);
    }
    terminal.insert_before(1, |buffer| Paragraph::new(line).render(buffer.area, buffer))
}

/// Owns raw mode and an inline viewport using a caller-provided writer.
#[derive(Debug)]
pub struct InlineTerminal<W: Write> {
    terminal: Option<Terminal<CrosstermBackend<W>>>,
    raw_active: bool,
    owned: bool,
    screen_failed: bool,
}

impl<W: Write> InlineTerminal<W> {
    /// The caller is responsible for checking terminal ownership and interactivity.
    /// # Errors
    /// Returns an error if the height, raw-mode transition or terminal setup fails.
    pub fn open(writer: W, height: u16) -> io::Result<Self> {
        if height == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "inline height must be nonzero",
            ));
        }
        if TERMINAL_OWNED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "inline terminal already owned or restoration failed",
            ));
        }
        if let Err(error) = enable_raw_mode() {
            TERMINAL_OWNED.store(false, Ordering::Release);
            return Err(error);
        }
        let terminal = Terminal::with_options(
            CrosstermBackend::new(writer),
            TerminalOptions {
                viewport: Viewport::Inline(height),
            },
        );
        match terminal {
            Ok(terminal) => Ok(Self {
                terminal: Some(terminal),
                raw_active: true,
                owned: true,
                screen_failed: false,
            }),
            Err(error) => match disable_raw_mode() {
                Ok(()) => {
                    TERMINAL_OWNED.store(false, Ordering::Release);
                    Err(error)
                }
                Err(restore) => Err(io::Error::other(format!(
                    "terminal setup failed: {error}; raw-mode restoration failed: {restore}"
                ))),
            },
        }
    }
    pub fn terminal_mut(&mut self) -> Option<&mut Terminal<CrosstermBackend<W>>> {
        self.terminal.as_mut()
    }

    /// Print already-formatted tracing records directly into native terminal scrollback above the
    /// inline viewport, preserving ANSI styles and native terminal line wrapping.
    ///
    /// Follows Cloud Terrastodon's `InlineTerminal::print_logs` contract (`ca43c85c`): clear the
    /// viewport at its origin, write lines terminated with explicit CRLF (for raw mode), then call
    /// `terminal.resize(...)` to re-anchor the inline viewport at the terminal's actual cursor.
    ///
    /// # Errors
    /// Returns an error if the terminal is closed or any terminal write/resize fails.
    pub fn print_logs(&mut self, records: &[String]) -> io::Result<()> {
        if records.is_empty() {
            return Ok(());
        }
        let terminal = self
            .terminal
            .as_mut()
            .ok_or_else(|| io::Error::other("inline terminal is closed"))?;
        terminal.autoresize()?;
        let origin = terminal.get_frame().area().as_position();
        terminal.clear()?;
        terminal.set_cursor_position(origin)?;
        write_formatted_logs(terminal.backend_mut(), records)?;
        terminal.resize(terminal.size()?.into())?;
        Write::flush(terminal.backend_mut())?;
        Ok(())
    }

    /// Attempt all restoration steps, returning the first failure.
    /// # Errors
    /// Returns an error if clearing, cursor restoration, flushing or raw-mode restoration fails.
    pub fn close(&mut self) -> io::Result<()> {
        if !self.owned {
            return Ok(());
        }
        let screen = if let Some(mut terminal) = self.terminal.take() {
            let origin = terminal.get_frame().area().as_position();
            let clear = terminal.clear();
            let position = terminal.set_cursor_position(origin);
            let cursor = terminal.show_cursor();
            let flush = Write::flush(terminal.backend_mut());
            clear.and(position).and(cursor).and(flush)
        } else {
            Ok(())
        };
        self.screen_failed |= screen.is_err();
        let raw = if self.raw_active {
            let result = disable_raw_mode();
            if result.is_ok() {
                self.raw_active = false;
            }
            result
        } else {
            Ok(())
        };
        if !self.screen_failed && raw.is_ok() {
            self.owned = false;
            TERMINAL_OWNED.store(false, Ordering::Release);
        }
        if self.screen_failed && screen.is_ok() {
            return Err(io::Error::other(
                "terminal screen restoration previously failed",
            ));
        }
        screen.and(raw)
    }
}

impl<W: Write> Drop for InlineTerminal<W> {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

fn write_formatted_logs(mut writer: impl Write, records: &[String]) -> io::Result<()> {
    for record in records {
        for line in record.lines() {
            writer.write_all(line.as_bytes())?;
            // Raw mode can leave LF at the current column; explicit CRLF starts every line at col 0.
            writer.write_all(b"\r\n")?;
        }
    }
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_formatted_logs_preserves_ansi_unicode_and_crlf() {
        let records = vec![
            "\x1b[32mINFO\x1b[0m cleaned target\n  second line".to_string(),
            "\x1b[33mWARN\x1b[0m preserved scratch".to_string(),
        ];
        let mut out = Vec::new();
        write_formatted_logs(&mut out, &records).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "\x1b[32mINFO\x1b[0m cleaned target\r\n  second line\r\n\x1b[33mWARN\x1b[0m preserved scratch\r\n"
        );
    }
}
