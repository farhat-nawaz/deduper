use std::io::{IsTerminal, Write};

use deduper::{Observer, Phase, ScanEvent};

/// Terminal progress reporter writing live status updates to `stderr`.
pub struct TerminalObserver {
    enabled: bool,
}

impl TerminalObserver {
    pub fn new() -> Self {
        Self {
            enabled: std::io::stderr().is_terminal(),
        }
    }
}

impl Default for TerminalObserver {
    fn default() -> Self {
        Self::new()
    }
}

impl Observer for TerminalObserver {
    fn on_event(&self, event: ScanEvent<'_>) {
        if !self.enabled {
            return;
        }

        let mut stderr = std::io::stderr().lock();
        match event {
            ScanEvent::ProcessingFile(path) => {
                let _ = write!(stderr, "\r\x1b[2KProcessing: {}", path.display());
                let _ = stderr.flush();
            }
            ScanEvent::PhaseFinished(Phase::FullHash) => {
                let _ = write!(stderr, "\r\x1b[2K");
                let _ = stderr.flush();
            }
            ScanEvent::PhaseStarted(_)
            | ScanEvent::FileDeleted(_)
            | ScanEvent::FileSkipped { .. }
            | ScanEvent::PhaseFinished(_) => {}
        }
    }
}
