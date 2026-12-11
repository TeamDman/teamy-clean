/// High-level phase reported to the inline Ratatui progress UI and diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CleanPhase {
    Discovering,
    ValidatingTags,
    MeasuringTargets,
    WritingPlan,
    Completed,
}

impl CleanPhase {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Discovering => "Discovering",
            Self::ValidatingTags => "Validating",
            Self::MeasuringTargets => "Measuring",
            Self::WritingPlan => "Writing plan",
            Self::Completed => "Complete",
        }
    }
}

/// Typed progress facts emitted by the Cargo cleanup planner for decoupled UI rendering.
#[derive(Clone, Debug)]
pub enum CleanProgressEvent {
    PhaseChanged(CleanPhase),
    TagsDiscovered {
        total_tags: u64,
    },
    TargetsQueued {
        total_targets: u64,
    },
    TargetStarted {
        label: String,
        target_dir: String,
    },
    TargetFinished {
        label: String,
        target_dir: String,
        dedup_logical_bytes: u64,
        file_count: u64,
        preserved_count: u64,
        skipped: bool,
    },
}
