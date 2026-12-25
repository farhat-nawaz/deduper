#[cfg(not(unix))]
compile_error!("deduper currently supports Unix-like systems only");

pub mod cache;
pub mod config;
pub mod error;
pub mod events;
pub mod fs;
pub mod hash;
pub mod pattern;
pub mod pipeline;
pub mod plan;

pub use cache::{CacheEntryKind, CacheKey, HashCache, default_cache_path};
pub use config::{
    Action, DirMatchScope, FileFilter, FileSize, HashAlgorithm, KeepPolicy, KeepStrategy,
    ScanConfig, SortBy, TimeSpec, parse_time_spec,
};
pub use error::{DedupError, DedupResult, ScanWarning};
pub use events::{NoopObserver, Observer, Phase, ScanEvent};
pub use fs::{FileIdentity, FileInfo};
pub use hash::ContentHash;
pub use pattern::PathPattern;
pub use pipeline::{DuplicateGroup, HardlinkGroup, ScanReport, ScanStats, scan};
pub use plan::{
    DeletedGroupReport, DeletionGroup, DeletionPlan, ExecutionReport, PLAN_MANIFEST_VERSION,
    PlanManifest, SkipReason, SkippedFile, execute_deletion_plan, execute_plan, plan_deletion,
    plan_deletion_with_strategy,
};

/// High-level entry point for running duplicate detection, planning, and execution.
pub struct Deduper<'a> {
    config: ScanConfig,
    observer: &'a dyn Observer,
}

impl<'a> Deduper<'a> {
    pub fn new(config: ScanConfig) -> Self {
        static NOOP: NoopObserver = NoopObserver;
        Self {
            config,
            observer: &NOOP,
        }
    }

    pub fn with_observer(mut self, observer: &'a dyn Observer) -> Self {
        self.observer = observer;
        self
    }

    pub fn config(&self) -> &ScanConfig {
        &self.config
    }

    /// Runs the read-only discovery, fingerprinting, and full-hashing pipeline.
    pub fn scan(&self) -> DedupResult<ScanReport> {
        scan(&self.config, self.observer)
    }

    /// Converts a [`ScanReport`] into a [`DeletionPlan`] using the configured keep strategy.
    pub fn plan(&self, report: ScanReport) -> DeletionPlan {
        plan_deletion_with_strategy(report.groups, &self.config.keep)
    }

    /// Executes a [`DeletionPlan`] against the filesystem using the configured
    /// [`Action`] (or `Action::Delete` if called explicitly while config is `DryRun`).
    pub fn execute(&self, plan: &DeletionPlan) -> DedupResult<ExecutionReport> {
        let action = match &self.config.action {
            Action::DryRun => Action::Delete,
            other => other.clone(),
        };
        execute_plan(
            plan,
            &action,
            &self.config.roots,
            self.config.prune_empty_dirs,
            self.observer,
        )
    }

    /// Runs scan + plan, and executes the plan if `config.action` is mutating.
    pub fn run(&self) -> DedupResult<(DeletionPlan, Option<ExecutionReport>)> {
        let report = self.scan()?;
        let plan = self.plan(report);

        let execution = if self.config.action.is_mutating() {
            Some(execute_plan(
                &plan,
                &self.config.action,
                &self.config.roots,
                self.config.prune_empty_dirs,
                self.observer,
            )?)
        } else {
            None
        };

        Ok((plan, execution))
    }
}
