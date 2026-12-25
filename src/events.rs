use std::path::Path;

use crate::error::ScanWarning;
use crate::plan::SkipReason;

/// Pipeline phase reported via [`ScanEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Discover,
    Fingerprint,
    FullHash,
    VerifyBytes,
    Execute,
}

/// Structured lifecycle and progress events emitted during a scan or execution.
#[derive(Debug, Clone, Copy)]
pub enum ScanEvent<'a> {
    PhaseStarted(Phase),
    ProcessingFile(&'a Path),
    FileDeleted(&'a Path),
    FileTransformed(&'a Path),
    FileSkipped { path: &'a Path, reason: SkipReason },
    Warning(&'a ScanWarning),
    PhaseFinished(Phase),
}

/// Thread-safe sink for receiving progress and lifecycle events from the
/// deduplication engine.
pub trait Observer: Sync {
    fn on_event(&self, event: ScanEvent<'_>);
}

/// An [`Observer`] that ignores all events.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopObserver;

impl Observer for NoopObserver {
    fn on_event(&self, _event: ScanEvent<'_>) {}
}

impl<F> Observer for F
where
    F: Fn(ScanEvent<'_>) + Sync,
{
    fn on_event(&self, event: ScanEvent<'_>) {
        self(event);
    }
}
