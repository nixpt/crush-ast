//! CRUSH-800: a `HostCap`'s declared cost is charged against `max_steps`, the
//! same on the scheduler and `PortableVm`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::assembler::assemble;
use crate::vm::{Quotas, Value, VmError, VmResult};
use crate::{HostCap, HostCapCost, HostCapPoll, HostCapSpec, HostCaps, PendingPoll, PortableVm};

/// Returns `"x"` repeated `bytes` times (nothing for 0), or fails.
struct Priced {
    name: &'static str,
    cost: HostCapCost,
    bytes: usize,
    fail: bool,
    parks: bool,
    calls: Arc<AtomicUsize>,
}

impl Priced {
    fn new(cost: HostCapCost, bytes: usize) -> Self {
        Self {
            name: "test.fetch",
            cost,
            bytes,
            fail: false,
            parks: false,
            calls: Arc::default(),
        }
    }
}

struct Parked {
    polls_left: usize,
    result: Option<Result<Option<Value>, crate::host::HostCapError>>,
}

impl crate::PendingCapOp for Parked {
    fn poll(&mut self) -> PendingPoll {
        if self.polls_left > 0 {
            self.polls_left -= 1;
            return PendingPoll::Pending { wake_at: None };
        }
        PendingPoll::Ready(self.result.take().expect("polled after ready"))
    }
}

impl HostCap for Priced {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: self.name.to_string(),
            argc: Some(0),
            returns: true,
        }
    }

    fn call(&self, _args: Vec<Value>) -> Result<Option<Value>, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Err("no route".into());
        }
        Ok((self.bytes > 0).then(|| Value::Str("x".repeat(self.bytes))))
    }

    fn start_async(&self, args: Vec<Value>, deadline_ms: u64) -> HostCapPoll {
        let result = self.call_with_deadline(args, deadline_ms);
        if !self.parks {
            return HostCapPoll::Ready(result);
        }
        HostCapPoll::Pending {
            op: Box::new(Parked {
                polls_left: 2,
                result: Some(result),
            }),
            wake_at: None,
        }
    }

    fn cost(&self) -> HostCapCost {
        self.cost
    }
}

const FETCH: &str = "CAP_CALL \"test.fetch\" 0\nPOP\nHALT";
/// `FETCH`'s instructions.
const FETCH_STEPS: usize = 3;

/// Run on the scheduler, then on `PortableVm`.
fn run_both(
    src: &str,
    max_steps: usize,
    cap: impl Fn() -> Priced,
) -> [Result<VmResult, VmError>; 2] {
    let quotas = Quotas {
        max_steps,
        ..Quotas::default()
    };
    let host = || {
        let mut caps = HostCaps::new();
        caps.register(Box::new(cap()));
        caps
    };
    let program = assemble(src, Some(&["test.fetch", "io.print", "str.len"]), None).unwrap();
    let scheduler = crate::run_with_caps(&program, &quotas, Some(&host()));
    let mut vm = PortableVm::new(program);
    vm.set_quotas(quotas);
    vm.set_host_caps(host());
    [scheduler, vm.run()]
}

#[test]
fn a_capability_that_declares_nothing_costs_one_step() {
    for result in run_both(FETCH, 100, || Priced::new(HostCapCost::FREE, 5000)) {
        assert_eq!(result.unwrap().steps, FETCH_STEPS);
    }
}

#[test]
fn fixed_and_size_costs_are_added_to_the_steps() {
    let cost = HostCapCost::fixed(100).with_per_kib(10);
    // 2050 bytes at 10 a KiB: 20.02, rounded up.
    for result in run_both(FETCH, 1000, || Priced::new(cost, 2050)) {
        assert_eq!(result.unwrap().steps, FETCH_STEPS + 100 + 21);
    }
    // No result: only the fixed part.
    for result in run_both(FETCH, 1000, || Priced::new(cost, 0)) {
        assert_eq!(result.unwrap().steps, FETCH_STEPS + 100);
    }
}

#[test]
fn both_engines_stop_at_the_same_budget() {
    let cost = HostCapCost::fixed(40).with_per_kib(1024);
    let total = FETCH_STEPS + 40 + 7;
    for result in run_both(FETCH, total, || Priced::new(cost, 7)) {
        assert_eq!(result.unwrap().steps, total);
    }
    for result in run_both(FETCH, total - 1, || Priced::new(cost, 7)) {
        assert!(matches!(result, Err(VmError::StepQuota(n)) if n == total - 1));
    }
}

#[test]
fn a_call_the_budget_cannot_cover_never_runs() {
    let calls = Arc::new(AtomicUsize::new(0));
    for result in run_both(FETCH, 50, || Priced {
        calls: calls.clone(),
        ..Priced::new(HostCapCost::fixed(50), 1)
    }) {
        assert!(matches!(result, Err(VmError::StepQuota(50))));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn running_out_on_a_call_is_not_catchable() {
    let src = "\
ENTER_TRY caught
CAP_CALL \"test.fetch\" 0
EXIT_TRY
HALT
caught:
CAP_CALL \"io.print\" 1
HALT";
    // The fixed part, then the size part.
    for cost in [
        HostCapCost::fixed(500),
        HostCapCost::FREE.with_per_kib(1024),
    ] {
        for result in run_both(src, 100, || Priced::new(cost, 500)) {
            assert!(matches!(result, Err(VmError::StepQuota(100))));
        }
    }
}

#[test]
fn a_failed_call_pays_only_the_fixed_part() {
    let calls = Arc::new(AtomicUsize::new(0));
    let failing = || Priced {
        fail: true,
        calls: calls.clone(),
        ..Priced::new(HostCapCost::fixed(10).with_per_kib(1024), 9999)
    };
    // The failure itself, not `StepQuota`: 10 of 12 steps used.
    for result in run_both(FETCH, 12, failing) {
        assert!(
            matches!(&result, Err(VmError::CapFailed { .. })),
            "{result:?}"
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn a_parked_call_is_charged_like_one_that_returns_at_once() {
    let cost = HostCapCost::fixed(20).with_per_kib(1024);
    let parked = || Priced {
        parks: true,
        ..Priced::new(cost, 30)
    };
    for result in run_both(FETCH, 1000, parked) {
        assert_eq!(result.unwrap().steps, FETCH_STEPS + 20 + 30);
    }
    for result in run_both(FETCH, 40, parked) {
        assert!(matches!(result, Err(VmError::StepQuota(40))));
    }
}

#[test]
fn a_built_in_never_charges_a_host_capability_of_the_same_name() {
    let shadow = || Priced {
        name: "str.len",
        ..Priced::new(HostCapCost::fixed(500).with_per_kib(1024), 9)
    };
    let src = "PUSH_STR \"abc\"\nCAP_CALL \"str.len\" 1\nHALT";
    for result in run_both(src, 100, shadow) {
        let result = result.unwrap();
        assert_eq!(result.stack, vec![Value::Int(3)]);
        assert_eq!(result.steps, 3);
    }
}
