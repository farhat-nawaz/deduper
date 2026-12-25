use std::io::{IsTerminal, Write};
use std::sync::Mutex;

use deduper::{Observer, Phase, ScanEvent};

/// Terminal progress and warning reporter writing live updates to `stderr`.
pub struct TerminalObserver {
    show_progress: bool,
    show_warnings: bool,
    is_tty: bool,
    phase: Mutex<Option<Phase>>,
}

impl TerminalObserver {
    pub fn new(no_progress: bool, quiet: bool) -> Self {
        let is_tty = std::io::stderr().is_terminal();
        Self {
            show_progress: !no_progress && !quiet && is_tty,
            show_warnings: !quiet,
            is_tty,
            phase: Mutex::new(None),
        }
    }

    fn phase_label(phase: Option<Phase>) -> &'static str {
        match phase {
            Some(Phase::Discover) => "Scanning",
            Some(Phase::Fingerprint) => "Fingerprinting",
            Some(Phase::FullHash) => "Hashing",
            Some(Phase::VerifyBytes) => "Verifying",
            Some(Phase::Execute) => "Applying",
            None => "Processing",
        }
    }
}

impl Default for TerminalObserver {
    fn default() -> Self {
        Self::new(false, false)
    }
}

impl Observer for TerminalObserver {
    fn on_event(&self, event: ScanEvent<'_>) {
        match event {
            ScanEvent::PhaseStarted(phase) => {
                if let Ok(mut current) = self.phase.lock() {
                    *current = Some(phase);
                }
            }
            ScanEvent::ProcessingFile(path) => {
                if !self.show_progress {
                    return;
                }
                let phase = self.phase.lock().ok().and_then(|guard| *guard);
                let label = Self::phase_label(phase);
                let mut stderr = std::io::stderr().lock();
                let _ = write!(stderr, "\r\x1b[2K{label}: {}", path.display());
                let _ = stderr.flush();
            }
            ScanEvent::Warning(warning) => {
                if !self.show_warnings {
                    return;
                }
                let mut stderr = std::io::stderr().lock();
                if self.show_progress && self.is_tty {
                    let _ = write!(stderr, "\r\x1b[2K");
                }
                let _ = writeln!(stderr, "warning: {warning}");
                let _ = stderr.flush();
            }
            ScanEvent::PhaseFinished(Phase::FullHash | Phase::VerifyBytes | Phase::Execute) => {
                if !self.show_progress {
                    return;
                }
                let mut stderr = std::io::stderr().lock();
                let _ = write!(stderr, "\r\x1b[2K");
                let _ = stderr.flush();
            }
            ScanEvent::FileDeleted(_)
            | ScanEvent::FileTransformed(_)
            | ScanEvent::FileSkipped { .. }
            | ScanEvent::PhaseFinished(_) => {}
        }
    }
}
