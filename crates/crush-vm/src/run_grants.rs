//! The capabilities the current run holds, for host capabilities that derive an
//! OS sandbox profile from them (CRUSH-737). Thread-local, like [`crate::wall`].
//!
//! Outside a VM run nothing is granted, so a capability called directly gets the
//! narrowest profile.

use std::cell::RefCell;
use std::sync::Arc;

thread_local! {
    static GRANTS: RefCell<Option<Arc<[String]>>> = const { RefCell::new(None) };
}

/// Restores the enclosing run's grants when dropped.
pub struct GrantsGuard(Option<Arc<[String]>>);

impl Drop for GrantsGuard {
    fn drop(&mut self) {
        GRANTS.with(|g| *g.borrow_mut() = self.0.take());
    }
}

/// Make `grants` the current run's on this thread. A nested run replaces them:
/// it holds its own capabilities, not the enclosing run's.
#[must_use]
pub fn enter(grants: Arc<[String]>) -> GrantsGuard {
    GrantsGuard(GRANTS.with(|g| g.borrow_mut().replace(grants)))
}

/// The capabilities of the run on this thread; empty outside one.
pub fn current() -> Arc<[String]> {
    GRANTS
        .with(|g| g.borrow().clone())
        .unwrap_or_else(|| Arc::from([]))
}
