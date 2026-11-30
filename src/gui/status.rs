//! Background patch-state tracking for the window.
//!
//! The window checks the selected game folder on a worker thread because the
//! verification hashes every recorded file and its backup copy. The check is
//! tied to a generation number: starting a new one (because the folder changed
//! or a task finished) discards a result from an older check, so a slow check
//! can never overwrite the status of the folder the user is looking at now.

use crate::gui::validate::PatchReadiness;
use crate::ops::{Installation, PatchKind, PatchStatus};

/// One check to run on a worker thread.
#[derive(Clone, Debug)]
pub struct Check {
    /// Identifies the check so a late result can be discarded.
    pub generation: u64,
    /// The installation to inspect.
    pub installation: Installation,
}

/// The window's view of the patch check for the selected game folder.
#[derive(Clone, Debug, Default)]
pub struct PatchWatcher {
    generation: u64,
    checking: bool,
    status: Option<PatchStatus>,
    problem: Option<String>,
}

impl PatchWatcher {
    /// Start a check, clearing the old result and invalidating older checks.
    pub fn begin(&mut self, installation: Installation) -> Check {
        self.generation = self.generation.wrapping_add(1);
        self.checking = true;
        self.status = None;
        self.problem = None;
        Check {
            generation: self.generation,
            installation,
        }
    }

    /// Forget the status, for example when no game folder is selected.
    pub fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.checking = false;
        self.status = None;
        self.problem = None;
    }

    /// Record a failure that happened before a check could start.
    pub fn fail(&mut self, error: String) {
        self.generation = self.generation.wrapping_add(1);
        self.checking = false;
        self.status = None;
        self.problem = Some(error);
    }

    /// Accept a worker result. Returns false when it belongs to an older check.
    pub fn finish(&mut self, generation: u64, result: Result<PatchStatus, String>) -> bool {
        if generation != self.generation {
            return false;
        }
        self.checking = false;
        match result {
            Ok(status) => self.status = Some(status),
            Err(error) => self.problem = Some(error),
        }
        true
    }

    /// Whether a check is still running.
    pub fn checking(&self) -> bool {
        self.checking
    }

    /// The last completed status for the current folder, if any.
    pub fn status(&self) -> Option<&PatchStatus> {
        self.status.as_ref()
    }

    /// The reason the last check could not complete.
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// The patch state in the form the readiness calculation uses.
    pub fn readiness(&self) -> PatchReadiness {
        if self.checking {
            return PatchReadiness::Checking;
        }
        if self.problem.is_some() {
            return PatchReadiness::Unresolved;
        }
        match self.status.as_ref().map(|status| status.kind) {
            Some(PatchKind::NoRecord) => PatchReadiness::NoRecord,
            Some(PatchKind::EmptyRecord) => PatchReadiness::EmptyRecord,
            Some(PatchKind::Installed) if self.status.as_ref().is_some_and(|s| s.restorable) => {
                PatchReadiness::Installed
            }
            Some(PatchKind::Interrupted) if self.status.as_ref().is_some_and(|s| s.restorable) => {
                PatchReadiness::Interrupted
            }
            Some(PatchKind::Changed) => PatchReadiness::Changed,
            _ => PatchReadiness::Unresolved,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::ops::Store;

    fn installation(name: &str) -> Installation {
        Store::with_base(Path::new("state")).installation(Path::new(name))
    }

    fn status(kind: PatchKind) -> PatchStatus {
        PatchStatus {
            kind,
            files: 3,
            installed: 1,
            backup: None,
            problem: None,
            restorable: matches!(kind, PatchKind::Installed | PatchKind::Interrupted),
        }
    }

    #[test]
    fn a_late_result_from_the_previous_folder_is_discarded() {
        let mut watcher = PatchWatcher::default();
        let first = watcher.begin(installation("First Game"));
        let second = watcher.begin(installation("Second Game"));

        assert!(
            !watcher.finish(first.generation, Ok(status(PatchKind::Installed))),
            "the first result belongs to the old folder"
        );
        assert!(watcher.checking(), "the second check is still running");
        assert!(watcher.status().is_none());
        assert_eq!(watcher.readiness(), PatchReadiness::Checking);

        assert!(watcher.finish(second.generation, Ok(status(PatchKind::NoRecord))));
        assert!(!watcher.checking());
        assert_eq!(watcher.readiness(), PatchReadiness::NoRecord);
    }

    #[test]
    fn clearing_the_folder_ignores_a_result_that_arrives_later() {
        let mut watcher = PatchWatcher::default();
        let check = watcher.begin(installation("Game"));
        watcher.clear();

        assert!(!watcher.finish(check.generation, Ok(status(PatchKind::Installed))));
        assert_eq!(watcher.readiness(), PatchReadiness::Unresolved);
        assert!(watcher.status().is_none());
    }

    #[test]
    fn an_error_is_kept_for_the_current_folder_only() {
        let mut watcher = PatchWatcher::default();
        let old = watcher.begin(installation("Old"));
        let current = watcher.begin(installation("Current"));

        assert!(!watcher.finish(old.generation, Err("old failure".to_owned())));
        assert!(watcher.problem().is_none());
        assert!(watcher.finish(current.generation, Err("unreadable record".to_owned())));
        assert_eq!(watcher.problem(), Some("unreadable record"));
        assert_eq!(watcher.readiness(), PatchReadiness::Unresolved);
    }

    #[test]
    fn a_local_failure_is_reported_without_a_check() {
        let mut watcher = PatchWatcher::default();
        watcher.fail("no per-user data folder".to_owned());

        assert!(!watcher.checking());
        assert_eq!(watcher.problem(), Some("no per-user data folder"));
        assert_eq!(watcher.readiness(), PatchReadiness::Unresolved);
    }

    #[test]
    fn readiness_maps_every_patch_kind() {
        let cases = [
            (PatchKind::NoRecord, PatchReadiness::NoRecord),
            (PatchKind::EmptyRecord, PatchReadiness::EmptyRecord),
            (PatchKind::Installed, PatchReadiness::Installed),
            (PatchKind::Interrupted, PatchReadiness::Interrupted),
            (PatchKind::Changed, PatchReadiness::Changed),
            (PatchKind::Unresolved, PatchReadiness::Unresolved),
        ];
        for (kind, expected) in cases {
            let mut watcher = PatchWatcher::default();
            let check = watcher.begin(installation("Game"));
            assert!(watcher.finish(check.generation, Ok(status(kind))));
            assert_eq!(watcher.readiness(), expected, "{kind:?}");
        }
    }
}
