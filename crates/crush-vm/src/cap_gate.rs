//! Load-time verdicts for `CAP_CALL` (prototype).
//!
//! Whether a capability call is allowed depends on the program's manifest
//! `permissions` and the host's `Quotas` (`allowed_caps`, `allow_any_cap`),
//! all fixed for a run. So the answer for a constant-pool name is the same
//! every time; [`CapGate`] works it out on first use and keeps it, so a hot
//! loop of capability calls pays one array read instead of a hash-set lookup
//! and a scan of `allowed_caps` per call. A grant that can expire
//! (`allowed_caps_expiry`) depends on the clock, so runs with one never cache
//! and check every call as before. Errors are rebuilt per refusal, so a
//! refusal reads exactly as it did.

use std::cell::{Cell, OnceCell};
use std::collections::HashSet;

use crate::caps::CapabilitySpec;
use crate::host::{HostCap, HostCaps};
use crate::vm::{Quotas, VmError};

/// Cached per constant-pool index: unknown, allowed, not declared, denied.
const UNKNOWN: u8 = 0;
const ALLOWED: u8 = 1;
const NOT_DECLARED: u8 = 2;
const DENIED: u8 = 3;

/// Facts about a constant used as a capability name, cached with the verdict.
const FLAG_KNOWN: u8 = 1 << 0;
const FLAG_TEXT: u8 = 1 << 1;
const FLAG_MAYBE_INDEX: u8 = 1 << 2;
const FLAG_BUILTIN: u8 = 1 << 3;

pub(crate) struct CapGate<'a> {
    declared: HashSet<&'a str>,
    quotas: &'a Quotas,
    cacheable: bool,
    verdicts: Vec<Cell<u8>>,
    flags: Vec<Cell<u8>>,
    host_caps: Option<&'a HostCaps>,
    /// The host handler each constant names, looked up on first use.
    handlers: Vec<OnceCell<Option<&'a dyn HostCap>>>,
    /// The built-in spec each constant names, looked up on first use.
    specs: Vec<OnceCell<Option<&'static CapabilitySpec>>>,
}

impl<'a> CapGate<'a> {
    pub(crate) fn new(
        program: &'a crate::bytecode::Program,
        quotas: &'a Quotas,
        host_caps: Option<&'a HostCaps>,
    ) -> Self {
        let declared = program
            .manifest
            .permissions
            .iter()
            .map(String::as_str)
            .collect();
        let n = program.consts.len();
        Self {
            declared,
            quotas,
            cacheable: quotas.allowed_caps_expiry.is_empty(),
            verdicts: (0..n).map(|_| Cell::new(UNKNOWN)).collect(),
            flags: (0..n).map(|_| Cell::new(0)).collect(),
            host_caps,
            handlers: (0..n).map(|_| OnceCell::new()).collect(),
            specs: (0..n).map(|_| OnceCell::new()).collect(),
        }
    }

    /// Whether `cap` is listed in the program's manifest `permissions`.
    pub(crate) fn is_declared(&self, cap: &str) -> bool {
        self.declared.contains(cap)
    }

    /// [`crate::scheduler::check_cap_permitted`] for a computed name (no
    /// constant to cache under, e.g. a polyglot gate).
    pub(crate) fn check_name(&self, cap: &str) -> Result<(), VmError> {
        crate::scheduler::check_cap_permitted(cap, self.declared.contains(cap), self.quotas)
    }

    /// [`check_name`](Self::check_name) for the capability named by constant
    /// `idx`, cached when the run's grants can't change.
    #[inline(never)]
    pub(crate) fn check(&self, idx: usize, cap: &str) -> Result<(), VmError> {
        if self.cacheable
            && let Some(slot) = self.verdicts.get(idx)
            && slot.get() == ALLOWED
        {
            return Ok(());
        }
        self.check_slow(idx, cap)
    }

    #[cold]
    #[inline(never)]
    fn check_slow(&self, idx: usize, cap: &str) -> Result<(), VmError> {
        if !self.cacheable {
            return self.check_name(cap);
        }
        let Some(slot) = self.verdicts.get(idx) else {
            return self.check_name(cap);
        };
        match slot.get() {
            ALLOWED => Ok(()),
            NOT_DECLARED => Err(VmError::CapNotDeclared(cap.to_string())),
            DENIED => Err(VmError::CapDenied(cap.to_string())),
            _ => {
                let result = self.check_name(cap);
                slot.set(match &result {
                    Ok(()) => ALLOWED,
                    Err(VmError::CapNotDeclared(_)) => NOT_DECLARED,
                    Err(VmError::CapDenied(_)) => DENIED,
                    // Not a verdict we can replay exactly: don't cache it.
                    Err(_) => UNKNOWN,
                });
                result
            }
        }
    }

    #[inline(never)]
    fn flags(&self, idx: usize, cap: &str) -> u8 {
        match self.flags.get(idx) {
            Some(cell) if cell.get() & FLAG_KNOWN != 0 => cell.get(),
            _ => self.flags_slow(idx, cap),
        }
    }

    #[cold]
    #[inline(never)]
    fn flags_slow(&self, idx: usize, cap: &str) -> u8 {
        let f = compute_flags(cap);
        if let Some(cell) = self.flags.get(idx) {
            cell.set(f);
        }
        f
    }

    /// [`crate::cosm_rt::is_text_cap`], cached per constant.
    #[inline(never)]
    pub(crate) fn is_text(&self, idx: usize, cap: &str) -> bool {
        self.flags(idx, cap) & FLAG_TEXT != 0
    }

    /// Whether `cap` is one of the names [`crate::cosm_rt::is_index_cap`]
    /// can accept (it still has to look at the arguments).
    #[inline(never)]
    pub(crate) fn maybe_index(&self, idx: usize, cap: &str) -> bool {
        self.flags(idx, cap) & FLAG_MAYBE_INDEX != 0
    }

    /// The host handler for the capability named by constant `idx`
    /// (`HostCaps::get`), cached: the registry doesn't change during a run.
    #[inline(never)]
    pub(crate) fn handler(&self, idx: usize, cap: &str) -> Option<&'a dyn HostCap> {
        let host = self.host_caps?;
        match self.handlers.get(idx) {
            Some(cell) => *cell.get_or_init(|| host.get(cap)),
            None => host.get(cap),
        }
    }

    /// The VM built-in spec for the capability named by constant `idx`
    /// (`crate::capabilities()`), cached.
    #[inline(never)]
    pub(crate) fn builtin_spec(&self, idx: usize, cap: &str) -> Option<&'static CapabilitySpec> {
        match self.specs.get(idx) {
            Some(cell) => *cell.get_or_init(|| crate::caps::capabilities().get(cap)),
            None => crate::caps::capabilities().get(cap),
        }
    }

    /// Whether `cap` is a VM built-in (`crate::capabilities()`).
    #[inline(never)]
    pub(crate) fn is_builtin(&self, idx: usize, cap: &str) -> bool {
        self.flags(idx, cap) & FLAG_BUILTIN != 0
    }
}

fn compute_flags(cap: &str) -> u8 {
    let mut f = FLAG_KNOWN;
    if crate::cosm_rt::is_text_cap(cap) {
        f |= FLAG_TEXT;
    }
    if matches!(cap, "arr_get" | "arr_set" | "define_field") {
        f |= FLAG_MAYBE_INDEX;
    }
    if crate::caps::capabilities().contains_key(cap) {
        f |= FLAG_BUILTIN;
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(perms: &[&str], consts: &[&str]) -> crate::bytecode::Program {
        let mut p = crate::bytecode::Program::default();
        p.manifest.permissions = perms.iter().map(|s| s.to_string()).collect();
        p.consts = consts.iter().map(|s| s.to_string()).collect();
        p
    }

    #[test]
    fn verdicts_are_cached_and_read_the_same_as_uncached() {
        let p = program(
            &["fs.cat", "env.get"],
            &["fs.cat", "env.get", "net.http_get"],
        );
        let q = Quotas {
            allowed_caps: Some(vec!["fs.*".to_string()]),
            ..Quotas::default()
        };
        let gate = CapGate::new(&p, &q, None);
        for _ in 0..3 {
            assert!(gate.check(0, "fs.cat").is_ok());
            assert!(
                matches!(gate.check(1, "env.get"), Err(VmError::CapDenied(c)) if c == "env.get")
            );
            assert!(
                matches!(gate.check(2, "net.http_get"), Err(VmError::CapNotDeclared(c)) if c == "net.http_get")
            );
        }
        assert_eq!(gate.verdicts[0].get(), ALLOWED);
        assert_eq!(gate.verdicts[1].get(), DENIED);
        assert_eq!(gate.verdicts[2].get(), NOT_DECLARED);
    }

    #[test]
    fn expiring_grants_are_never_cached() {
        let p = program(&["fs.cat"], &["fs.cat"]);
        let q = Quotas {
            allowed_caps: Some(vec!["fs.cat".to_string()]),
            allowed_caps_expiry: vec![(
                "fs.cat".to_string(),
                std::time::Instant::now() + std::time::Duration::from_secs(3600),
            )],
            ..Quotas::default()
        };
        let gate = CapGate::new(&p, &q, None);
        assert!(gate.check(0, "fs.cat").is_ok());
        assert_eq!(gate.verdicts[0].get(), UNKNOWN);
    }

    #[test]
    fn flags_match_the_uncached_tests() {
        let p = program(&[], &["io.print", "arr_get", "str.len", "made.up"]);
        let q = Quotas::default();
        let gate = CapGate::new(&p, &q, None);
        for (i, cap) in ["io.print", "arr_get", "str.len", "made.up"]
            .iter()
            .enumerate()
        {
            assert_eq!(gate.is_text(i, cap), crate::cosm_rt::is_text_cap(cap));
            assert_eq!(
                gate.is_builtin(i, cap),
                crate::caps::capabilities().contains_key(cap)
            );
        }
        assert!(gate.maybe_index(1, "arr_get"));
        assert!(!gate.maybe_index(2, "str.len"));
    }
}
