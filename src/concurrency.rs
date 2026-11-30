//! Pick a bounded worker count for CPU-heavy work.
//!
//! The patcher never asks the operating system for an unbounded pool. It
//! combines the CPUs the process may use, an estimated memory cost per job, the
//! amount of pending work, and optional local overrides:
//!
//! - `PROMILIAEN_JOBS=<n>` requests an exact worker count (bounded by work).
//! - `PROMILIAEN_MEMORY_MB=<n>` caps the memory used by parallel buffers.
//!
//! Unknown CPU capacity, a job too small to split, or a budget that cannot hold
//! two jobs all fall back to one worker. The decision is made once per
//! operation, so tests and users can reproduce either mode.

use std::thread;

use crate::config::Environment;

/// Environment variable that requests a worker count.
pub const JOBS_ENV: &str = "PROMILIAEN_JOBS";
/// Environment variable that sets the parallel buffer budget in MiB.
pub const MEMORY_ENV: &str = "PROMILIAEN_MEMORY_MB";
/// Budget used when [`MEMORY_ENV`] is not set.
pub const DEFAULT_BUDGET_MB: u64 = 512;

/// A worker count and the reason it was chosen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    /// Workers to use; at least one.
    pub workers: usize,
    /// Human-readable reason for the log.
    pub reason: String,
}

/// Decide with explicit inputs. Tests use this instead of process-wide state.
pub fn decide(
    cores: Option<usize>,
    requested: Option<usize>,
    budget_mb: Option<u64>,
    work: usize,
    per_job_mb: u64,
    min_work: usize,
) -> Decision {
    if work <= 1 {
        return Decision {
            workers: 1,
            reason: "one work item".to_owned(),
        };
    }
    let minimum = min_work.max(2);
    if work < minimum {
        return Decision {
            workers: 1,
            reason: format!("small job ({work} work items)"),
        };
    }
    if let Some(requested) = requested {
        let workers = requested.max(1).min(work);
        return Decision {
            workers,
            reason: format!("{JOBS_ENV}={workers} (bounded by {work} work items)"),
        };
    }
    let Some(cores) = cores else {
        return Decision {
            workers: 1,
            reason: "available CPU count is unknown".to_owned(),
        };
    };
    if cores <= 1 {
        return Decision {
            workers: 1,
            reason: "one available CPU".to_owned(),
        };
    }
    let budget = budget_mb.unwrap_or(DEFAULT_BUDGET_MB);
    let per_job_mb = per_job_mb.max(1);
    let by_memory = (budget / per_job_mb).max(1) as usize;
    let workers = cores.min(by_memory).min(work);
    if workers <= 1 {
        return Decision {
            workers: 1,
            reason: format!("memory budget {budget} MiB cannot hold two {per_job_mb} MiB jobs"),
        };
    }
    Decision {
        workers,
        reason: format!(
            "{cores} CPUs, {budget} MiB budget, {per_job_mb} MiB per job, {work} work items"
        ),
    }
}

/// Resolve the decision from environment overrides and the running machine.
pub fn resolve(
    environment: &impl Environment,
    work: usize,
    per_job_mb: u64,
    min_work: usize,
) -> Decision {
    let requested = parse(environment, JOBS_ENV)
        .map(|value| usize::try_from(value).unwrap_or(usize::MAX).max(1));
    let budget = parse(environment, MEMORY_ENV);
    let cores = thread::available_parallelism()
        .ok()
        .map(std::num::NonZeroUsize::get);
    decide(cores, requested, budget, work, per_job_mb, min_work)
}

fn parse(environment: &impl Environment, name: &str) -> Option<u64> {
    let value = environment.var_os(name)?;
    let text = value.to_str()?.trim();
    if text.is_empty() {
        return None;
    }
    text.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_single_cpu_stays_serial() {
        let decision = decide(Some(1), None, None, 32, 40, 2);

        assert_eq!(decision.workers, 1);
        assert!(
            decision.reason.contains("one available CPU"),
            "{}",
            decision.reason
        );
    }

    #[test]
    fn multiple_workers_use_cpu_memory_and_work() {
        assert_eq!(decide(Some(6), None, None, 32, 40, 2).workers, 6);
        assert_eq!(decide(Some(16), Some(4), None, 32, 40, 2).workers, 4);
        assert_eq!(decide(Some(16), None, Some(120), 32, 40, 2).workers, 3);
        assert_eq!(decide(Some(16), None, None, 3, 40, 2).workers, 3);
    }

    #[test]
    fn a_low_memory_budget_or_small_job_stays_serial() {
        let low = decide(Some(6), None, Some(40), 32, 40, 2);
        assert_eq!(low.workers, 1);
        assert!(low.reason.contains("cannot hold two"), "{}", low.reason);

        let small = decide(Some(6), None, None, 1, 40, 2);
        assert_eq!(small.workers, 1);
        assert!(small.reason.contains("one work item"), "{}", small.reason);
    }

    #[test]
    fn unknown_cpu_capacity_stays_serial() {
        let decision = decide(None, None, None, 32, 40, 2);

        assert_eq!(decision.workers, 1);
        assert!(decision.reason.contains("unknown"), "{}", decision.reason);
    }

    #[test]
    fn an_explicit_request_is_bounded_by_the_work() {
        let decision = decide(Some(8), Some(20), None, 5, 40, 2);

        assert_eq!(decision.workers, 5);
        assert!(
            decision.reason.contains("PROMILIAEN_JOBS=5"),
            "{}",
            decision.reason
        );
    }
}
