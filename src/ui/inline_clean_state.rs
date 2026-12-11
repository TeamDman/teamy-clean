use super::drive_space_info::DriveSpaceInfo;
use crate::cleaners::cargo::CleanPhase;
use crate::cleaners::cargo::CleanProgressEvent;
use ratatui::Frame;
use ratatui::layout::Constraint;
use ratatui::layout::Direction;
use ratatui::layout::Layout;
use ratatui::style::Color;
use ratatui::style::Modifier;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::LineGauge;
use ratatui::widgets::Paragraph;
use std::collections::VecDeque;
use std::time::Duration;

const MAX_TOP_TARGETS: usize = 5;

/// Heaviest target row displayed in the inline Ratatui progress panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopTargetRow {
    pub label: String,
    pub target_dir: String,
    pub bytes: u64,
    pub file_count: u64,
    pub preserved_count: u64,
}

/// Pure, bounded UI state reduced from [`CleanProgressEvent`] for deterministic inline rendering.
#[derive(Clone, Debug)]
pub struct InlineCleanState {
    pub phase: CleanPhase,
    pub discovered_tags: u64,
    pub queued_targets: u64,
    pub completed_targets: u64,
    pub skipped_targets: u64,
    pub total_files: u64,
    pub reclaimable_bytes: u64,
    pub preserved_entries: u64,
    pub active_targets: VecDeque<String>,
    pub top_targets: Vec<TopTargetRow>,
    pub drive_space: Vec<DriveSpaceInfo>,
    pub elapsed: Duration,
}

impl InlineCleanState {
    #[must_use]
    pub fn new(drive_space: Vec<DriveSpaceInfo>) -> Self {
        Self {
            phase: CleanPhase::Discovering,
            discovered_tags: 0,
            queued_targets: 0,
            completed_targets: 0,
            skipped_targets: 0,
            total_files: 0,
            reclaimable_bytes: 0,
            preserved_entries: 0,
            active_targets: VecDeque::new(),
            top_targets: Vec::new(),
            drive_space,
            elapsed: Duration::ZERO,
        }
    }

    pub fn apply_event(&mut self, event: CleanProgressEvent) {
        match event {
            CleanProgressEvent::PhaseChanged(phase) => {
                self.phase = phase;
                if phase != CleanPhase::MeasuringTargets {
                    self.active_targets.clear();
                }
            }
            CleanProgressEvent::TagsDiscovered { total_tags } => {
                self.discovered_tags = total_tags;
            }
            CleanProgressEvent::TargetsQueued { total_targets } => {
                self.queued_targets = total_targets;
            }
            CleanProgressEvent::TargetStarted { label, .. } => {
                if self.active_targets.len() >= 8 {
                    self.active_targets.pop_front();
                }
                self.active_targets.push_back(label);
            }
            CleanProgressEvent::TargetFinished {
                label,
                target_dir,
                dedup_logical_bytes,
                file_count,
                preserved_count,
                skipped,
            } => {
                self.completed_targets = self.completed_targets.saturating_add(1);
                if let Some(pos) = self.active_targets.iter().position(|item| item == &label) {
                    self.active_targets.remove(pos);
                }
                if skipped {
                    self.skipped_targets = self.skipped_targets.saturating_add(1);
                    return;
                }
                self.reclaimable_bytes = self.reclaimable_bytes.saturating_add(dedup_logical_bytes);
                self.total_files = self.total_files.saturating_add(file_count);
                self.preserved_entries = self.preserved_entries.saturating_add(preserved_count);

                self.top_targets.push(TopTargetRow {
                    label,
                    target_dir,
                    bytes: dedup_logical_bytes,
                    file_count,
                    preserved_count,
                });
                self.top_targets.sort_by(|a, b| {
                    b.bytes
                        .cmp(&a.bytes)
                        .then_with(|| a.target_dir.cmp(&b.target_dir))
                });
                self.top_targets.truncate(MAX_TOP_TARGETS);
            }
        }
    }

    #[must_use]
    #[expect(
        clippy::cast_precision_loss,
        reason = "progress bar ratio tolerates f64 mantissa precision for target counts"
    )]
    pub fn progress_ratio(&self) -> f64 {
        if self.queued_targets == 0 {
            return match self.phase {
                CleanPhase::Completed => 1.0,
                _ => 0.0,
            };
        }
        let ratio = (self.completed_targets as f64) / (self.queued_targets as f64);
        ratio.clamp(0.0, 1.0)
    }

    /// Render the compact inline progress panel using fixed-width numeric columns so live counters
    /// never shift adjacent text horizontally.
    #[expect(
        clippy::too_many_lines,
        reason = "renders the compact multi-row inline dashboard procedurally in one readable pass"
    )]
    pub fn render(&self, frame: &mut Frame<'_>) {
        let area = frame.area();
        if area.height == 0 || area.width == 0 {
            return;
        }

        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Min(0),
                Constraint::Length(u16::from(area.height >= 4)),
            ])
            .split(area);

        // Row 1: Phase + fixed-width stats.
        let elapsed_secs = self.elapsed.as_secs_f64();
        let header = Line::from(vec![
            Span::styled(
                format!("{:<12}", self.phase.label()),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(format!(" {elapsed_secs:>5.1}s | ")),
            Span::raw(format!(
                "{:>4}/{:<4} targets | ",
                self.completed_targets, self.queued_targets
            )),
            Span::raw(format!("{:>8} files | ", format_count(self.total_files))),
            Span::styled(
                format!("{:>10}", format_bytes(self.reclaimable_bytes)),
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" reclaimable"),
        ]);
        frame.render_widget(Paragraph::new(header), chunks[0]);

        // Row 2: Progress gauge + optional drive free-space summary.
        if chunks[1].height > 0 {
            let gauge_label = if let Some(first_drive) = self.drive_space.first() {
                format!(
                    "{:>5.1}% | {}: {} / {} free ",
                    self.progress_ratio() * 100.0,
                    first_drive.drive,
                    format_bytes(first_drive.free_bytes),
                    format_bytes(first_drive.total_bytes),
                )
            } else {
                format!(
                    "{:>5.1}% | {:>4} tags ",
                    self.progress_ratio() * 100.0,
                    self.discovered_tags
                )
            };
            let gauge = LineGauge::default()
                .ratio(self.progress_ratio())
                .label(gauge_label)
                .filled_style(Style::default().fg(Color::Cyan))
                .unfilled_style(Style::default().fg(Color::DarkGray));
            frame.render_widget(gauge, chunks[1]);
        }

        // Middle rows: Top heaviest targets found so far (or active workers while starting).
        let body_rows = usize::from(chunks[2].height);
        if body_rows > 0 {
            let mut lines: Vec<Line<'_>> = Vec::with_capacity(body_rows);
            for row in self.top_targets.iter().take(body_rows) {
                let mut spans = vec![
                    Span::styled(
                        format!("{:>10}  ", format_bytes(row.bytes)),
                        Style::default().fg(Color::Yellow),
                    ),
                    Span::styled(
                        format!("{:<24} ", truncate_chars(&row.label, 24)),
                        Style::default().add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("{:>7} files", format_count(row.file_count)),
                        Style::default().fg(Color::DarkGray),
                    ),
                ];
                if row.preserved_count > 0 {
                    spans.push(Span::styled(
                        format!("  [{} preserved]", row.preserved_count),
                        Style::default().fg(Color::Magenta),
                    ));
                }
                lines.push(Line::from(spans));
            }
            if lines.is_empty() && !self.active_targets.is_empty() {
                let active_list: String = self
                    .active_targets
                    .iter()
                    .take(4)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ");
                lines.push(Line::from(Span::styled(
                    format!("Scanning: {active_list}"),
                    Style::default().fg(Color::DarkGray),
                )));
            }
            frame.render_widget(Paragraph::new(lines), chunks[2]);
        }

        // Footer row.
        if chunks[3].height > 0 {
            let mut footer_spans = vec![Span::styled(
                "Ctrl+C: cancel",
                Style::default().fg(Color::DarkGray),
            )];
            if self.preserved_entries > 0 {
                footer_spans.push(Span::styled(
                    format!(
                        "  |  {} unrecognized target entries preserved",
                        self.preserved_entries
                    ),
                    Style::default().fg(Color::Magenta),
                ));
            }
            frame.render_widget(Paragraph::new(Line::from(footer_spans)), chunks[3]);
        }
    }
}

/// Format bytes using binary IEC units (`B`, `KiB`, `MiB`, `GiB`, `TiB`).
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "human-readable IEC byte display rounds to 1-2 decimal places"
)]
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    const TIB: f64 = GIB * 1024.0;

    let value = bytes as f64;
    if value >= TIB {
        format!("{:.2} TiB", value / TIB)
    } else if value >= GIB {
        format!("{:.2} GiB", value / GIB)
    } else if value >= MIB {
        format!("{:.1} MiB", value / MIB)
    } else if value >= KIB {
        format!("{:.1} KiB", value / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Format an integer count compactly (`12,345` or `1.2M`).
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "human-readable compact count display rounds to 1 decimal place"
)]
pub fn format_count(count: u64) -> String {
    if count >= 1_000_000 {
        format!("{:.1}M", (count as f64) / 1_000_000.0)
    } else if count >= 10_000 {
        format!("{:.1}k", (count as f64) / 1_000.0)
    } else {
        count.to_string()
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = text.chars().take(keep).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::TerminalOptions;
    use ratatui::Viewport;
    use ratatui::backend::TestBackend;

    #[test]
    fn renders_cleanly_at_normal_and_tiny_sizes_on_test_backend() {
        let mut state = InlineCleanState::new(Vec::new());
        state.apply_event(CleanProgressEvent::PhaseChanged(
            CleanPhase::MeasuringTargets,
        ));
        state.apply_event(CleanProgressEvent::TargetsQueued { total_targets: 4 });
        state.apply_event(CleanProgressEvent::TargetFinished {
            label: "big-workspace".to_string(),
            target_dir: r"G:\Repos\big-workspace\target".to_string(),
            dedup_logical_bytes: 3 * 1024 * 1024 * 1024,
            file_count: 12_500,
            preserved_count: 1,
            skipped: false,
        });
        state.elapsed = Duration::from_millis(1200);

        for (width, height) in [(100, 8), (40, 4), (20, 2)] {
            let mut terminal = Terminal::with_options(
                TestBackend::new(width, height),
                TerminalOptions {
                    viewport: Viewport::Inline(height),
                },
            )
            .unwrap();
            terminal.draw(|frame| state.render(frame)).unwrap();
        }
    }
}
