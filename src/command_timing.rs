use std::time::Duration;
use std::time::Instant;
use tracing::warn;

/// Coarse monotonic runtime guard that emits a single structured `warn!` if a command or phase
/// exceeds its expected completion budget without turning the budget into a hard timeout.
#[derive(Debug)]
pub struct CommandTimer {
    command: &'static str,
    started_at: Instant,
    expected: Duration,
    warned: bool,
}

impl CommandTimer {
    #[must_use]
    pub fn new(command: &'static str, expected: Duration) -> Self {
        Self {
            command,
            started_at: Instant::now(),
            expected,
            warned: false,
        }
    }

    pub fn checkpoint(&mut self, phase: &'static str) {
        if self.warned {
            return;
        }
        let elapsed = self.started_at.elapsed();
        if elapsed > self.expected {
            self.warned = true;
            warn!(
                command = self.command,
                phase,
                elapsed_ms = elapsed.as_millis(),
                expected_ms = self.expected.as_millis(),
                "Command exceeded expected runtime budget"
            );
        }
    }

    #[must_use]
    pub fn elapsed(&self) -> Duration {
        self.started_at.elapsed()
    }
}

impl Drop for CommandTimer {
    fn drop(&mut self) {
        self.checkpoint("command complete");
    }
}
