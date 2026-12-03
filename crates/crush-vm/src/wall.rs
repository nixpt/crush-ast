//! Wall-clock budget shared by the scheduler and `PortableVm` (CRUSH-186).
//!
//! `Quotas::max_wall_time_ms` used to be handed whole to every blocking
//! capability, so a program could chain `limit`-sized calls, and nothing
//! looked at the clock between instructions, so a plain `while true` with a
//! large `max_steps` ran for as long as it liked. The run now has one
//! deadline: the step loops check it every [`CHECK_EVERY`] instructions, and
//! blocking capabilities are given what is *left* of it.

use std::cell::Cell;
use std::time::{Duration, Instant};

use crate::vm::VmError;

/// Instructions between clock reads: `Instant::now()` is cheap but not free.
pub const CHECK_EVERY: usize = 1024;

thread_local! {
    /// The active run's deadline and its configured limit (for error text).
    static DEADLINE: Cell<Option<(Instant, u64)>> = const { Cell::new(None) };
}

/// Restores the previous deadline when dropped.
pub struct DeadlineGuard(Option<(Instant, u64)>);

impl Drop for DeadlineGuard {
    fn drop(&mut self) {
        DEADLINE.with(|d| d.set(self.0));
    }
}

/// Make `deadline` (from a `limit_ms` budget) the current run's deadline on
/// this thread. An already installed earlier deadline (an enclosing run) wins.
pub fn enter(deadline: Instant, limit_ms: u64) -> DeadlineGuard {
    let prev = DEADLINE.with(|d| d.get());
    let next = match prev {
        Some((p, _)) if p <= deadline => prev,
        _ => Some((deadline, limit_ms)),
    };
    DEADLINE.with(|d| d.set(next));
    DeadlineGuard(prev)
}

/// The active run's deadline and its configured limit on this thread, if any.
/// `parallel_map` hands this to its worker threads so items share the
/// caller's deadline instead of each starting a fresh one (#422).
pub fn current() -> Option<(Instant, u64)> {
    DEADLINE.with(|d| d.get())
}

/// The configured limit of the active run, if any (what an error should name).
pub fn limit_ms() -> Option<u64> {
    DEADLINE.with(|d| d.get()).map(|(_, l)| l)
}

/// Time left until the current run's deadline, if a run is active on this
/// thread. Blocking capabilities (`process.exec`) use this as their timeout.
pub fn remaining() -> Option<Duration> {
    DEADLINE
        .with(|d| d.get())
        .map(|(d, _)| d.saturating_duration_since(Instant::now()))
}

/// The budget to hand a blocking capability: what is left of the run's
/// deadline, or `limit_ms` when no run is active. Never 0 (0 reads as
/// "no time at all" to some callers); the step loop reports the real expiry.
pub fn remaining_ms(limit_ms: u64) -> u64 {
    remaining().map_or(limit_ms, |r| {
        u64::try_from(r.as_millis()).unwrap_or(u64::MAX).max(1)
    })
}

/// Fail-closed variant of [`remaining_ms`] for launching blocking capabilities.
/// If the active run's deadline has already elapsed, returns
/// `Err(VmError::WallTimeQuota)` instead of handing out a 1 ms grace slice.
pub fn remaining_ms_checked(limit_ms: u64) -> Result<u64, VmError> {
    let Some((deadline, active_limit)) = current() else {
        return Ok(limit_ms);
    };
    let now = Instant::now();
    if now >= deadline {
        return Err(expired(active_limit));
    }
    let left = deadline.saturating_duration_since(now);
    Ok(u64::try_from(left.as_millis()).unwrap_or(u64::MAX).max(1))
}

/// Effective deadline for a run with configured budget `limit_ms`: if an
/// enclosing run on this thread already installed an earlier deadline, the
/// earlier deadline (and its limit) wins.
pub fn effective_deadline(limit_ms: u64) -> Option<(Instant, u64)> {
    let local = deadline_in(limit_ms).map(|d| (d, limit_ms));
    match (current(), local) {
        (Some((outer, outer_limit)), Some((inner, _))) if outer <= inner => {
            Some((outer, outer_limit))
        }
        (Some(outer), None) => Some(outer),
        (_, inner) => inner,
    }
}

/// A deadline `limit_ms` from now, or `None` on `wasm32-unknown-unknown`, where
/// `Instant::now()` panics: there the run has no wall-clock deadline and the
/// browser host bounds runtime itself (CRUSH-186).
pub fn deadline_in(limit_ms: u64) -> Option<Instant> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = limit_ms;
        None
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        // `checked_add`: a huge limit (e.g. u64::MAX for "no limit") must not panic on
        // platforms whose Instant is a u64 of nanoseconds; it just means no deadline.
        Instant::now().checked_add(Duration::from_millis(limit_ms))
    }
}

/// `Instant::now() + ms`, or `None` when that is not representable (an
/// unlimited wall budget hands caps `u64::MAX`, #505) or on `wasm32`, where
/// `Instant::now()` panics.
pub fn instant_after(ms: u64) -> Option<Instant> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = ms;
        None
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        Instant::now().checked_add(Duration::from_millis(ms))
    }
}

/// Error for a run that outlived `Quotas::max_wall_time_ms`.
pub fn expired(limit_ms: u64) -> VmError {
    VmError::WallTimeQuota(limit_ms)
}

/// `Err(WallTimeQuota)` when `deadline` has passed.
pub fn check(deadline: Instant, limit_ms: u64) -> Result<(), VmError> {
    if Instant::now() >= deadline {
        return Err(expired(limit_ms));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remaining_ms_checked_fails_closed_after_deadline() {
        let past = Instant::now()
            .checked_sub(Duration::from_millis(5))
            .unwrap_or_else(Instant::now);
        let _guard = enter(past, 42);
        assert!(matches!(
            remaining_ms_checked(999),
            Err(VmError::WallTimeQuota(42))
        ));
    }

    #[test]
    fn remaining_ms_checked_returns_remaining_before_deadline() {
        let future = Instant::now() + Duration::from_secs(5);
        let _guard = enter(future, 5000);
        let left = remaining_ms_checked(99_000).expect("not expired");
        assert!((1..=5000).contains(&left), "unexpected remaining {left}");
    }

    #[test]
    fn effective_deadline_inherits_earlier_enclosing_deadline() {
        let outer = Instant::now() + Duration::from_millis(50);
        let _guard = enter(outer, 50);
        let (eff, eff_limit) = effective_deadline(60_000).expect("deadline");
        assert_eq!(eff, outer);
        assert_eq!(eff_limit, 50);
    }

    #[test]
    fn instant_after_u64_max_does_not_panic() {
        let _ = instant_after(u64::MAX);
    }

    #[test]
    fn scheduler_and_portable_vm_cap_dispatch_reject_expired_wall_deadline() {
        struct PanicCap(&'static str);
        impl crate::host::HostCap for PanicCap {
            fn spec(&self) -> crate::host::HostCapSpec {
                crate::host::HostCapSpec {
                    name: self.0.to_string(),
                    argc: Some(0),
                    returns: false,
                }
            }
            fn call(
                &self,
                _args: Vec<crate::vm::Value>,
            ) -> Result<Option<crate::vm::Value>, String> {
                panic!("cap {} must not be invoked after wall-clock expiry", self.0);
            }
            fn call_with_deadline(
                &self,
                _args: Vec<crate::vm::Value>,
                _budget_ms: u64,
            ) -> Result<Option<crate::vm::Value>, crate::host::HostCapError> {
                panic!("cap {} must not be invoked after wall-clock expiry", self.0);
            }
        }

        let mut prog = crate::assembler::assemble("CAP_CALL \"test.boom\" 0\nHALT\n", None, None)
            .expect("assemble");
        prog.manifest.permissions.push("test.boom".to_string());
        let past = Instant::now()
            .checked_sub(Duration::from_millis(5))
            .unwrap_or_else(Instant::now);
        let _guard = enter(past, 42);

        // 1. Scheduler dispatch site
        let mut sched_caps = crate::host::HostCaps::new();
        sched_caps.register(Box::new(PanicCap("test.boom")));
        let sched_err = crate::scheduler::run_scheduled(
            &prog,
            &crate::vm::Quotas::default(),
            Some(&sched_caps),
        )
        .expect_err("scheduler must fail closed on expired wall deadline");
        assert!(
            matches!(sched_err, VmError::WallTimeQuota(42)),
            "expected WallTimeQuota(42), got {sched_err:?}"
        );

        // 2. PortableVm dispatch site
        let mut pvm_caps = crate::host::HostCaps::new();
        pvm_caps.register(Box::new(PanicCap("test.boom")));
        let mut pvm = crate::portable_vm::PortableVm::new(prog);
        pvm.set_host_caps(pvm_caps);
        let pvm_err = pvm
            .run()
            .expect_err("PortableVm must fail closed on expired wall deadline");
        assert!(
            matches!(pvm_err, VmError::WallTimeQuota(42)),
            "expected WallTimeQuota(42), got {pvm_err:?}"
        );
    }
}
