// SPDX-License-Identifier: GPL-3.0-only
use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::error::GuiError;

/// How long a plan can wait for its confirmation before it must be made again.
pub const PLAN_LIFETIME: Duration = Duration::from_secs(120);

/// The most plans held at once. The webview cannot grow the store without bound: when it is
/// full, the oldest plan is dropped.
pub const MAX_PENDING_PLANS: usize = 16;

/// Time for the plan store, injected so expiry is tested without sleeping.
pub trait Clock: Send + Sync {
    fn now(&self) -> Instant;
}

/// The real clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// An opaque plan id. The webview sends this back and nothing else to run a plan.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct PlanId(String);

impl PlanId {
    /// The text the webview sends back. A made-up text is simply an unknown plan.
    pub fn from_text(text: &str) -> Self {
        Self(text.to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

struct Pending<R> {
    request: R,
    made: Instant,
}

struct Inner<R> {
    plans: HashMap<PlanId, Pending<R>>,
    counter: u64,
}

/// The plans waiting for a confirmation, held by the backend. The webview never supplies the
/// request to run: `run_plan` names an id, and the request comes from here. An id works once.
pub struct PlanStore<R, C: Clock = SystemClock> {
    inner: Mutex<Inner<R>>,
    clock: C,
    // Two keyed hashers: ids are not a count the webview could step through.
    keys: (RandomState, RandomState),
}

impl<R> PlanStore<R, SystemClock> {
    pub fn new() -> Self {
        Self::with_clock(SystemClock)
    }
}

impl<R> Default for PlanStore<R, SystemClock> {
    fn default() -> Self {
        Self::new()
    }
}

impl<R, C: Clock> PlanStore<R, C> {
    pub fn with_clock(clock: C) -> Self {
        Self {
            inner: Mutex::new(Inner {
                plans: HashMap::new(),
                counter: 0,
            }),
            clock,
            keys: (RandomState::new(), RandomState::new()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner<R>> {
        // A panic while the lock was held cannot leave a half-written plan: every update is a
        // single map operation. Take the data back rather than refuse everything afterwards.
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn next_id(&self, counter: u64) -> PlanId {
        let hash = |state: &RandomState| {
            let mut hasher = state.build_hasher();
            hasher.write_u64(counter);
            hasher.finish()
        };
        PlanId(format!(
            "{:016x}{:016x}",
            hash(&self.keys.0),
            hash(&self.keys.1)
        ))
    }

    /// Stores a validated request and returns the id that runs it.
    pub fn insert(&self, request: R) -> PlanId {
        let now = self.clock.now();
        let mut inner = self.lock();
        inner
            .plans
            .retain(|_, pending| now.duration_since(pending.made) <= PLAN_LIFETIME);
        while inner.plans.len() >= MAX_PENDING_PLANS {
            let oldest = inner
                .plans
                .iter()
                .min_by_key(|(_, pending)| pending.made)
                .map(|(id, _)| id.clone());
            match oldest {
                Some(id) => inner.plans.remove(&id),
                None => break,
            };
        }
        inner.counter += 1;
        let id = self.next_id(inner.counter);
        inner
            .plans
            .insert(id.clone(), Pending { request, made: now });
        id
    }

    /// Removes the plan and returns its request, once. A second call, an unknown id and a
    /// discarded plan are all `PlanUnknown`; a plan past its lifetime is `PlanExpired` (and is
    /// removed, so asking again says unknown).
    pub fn take(&self, id: &PlanId) -> Result<R, GuiError> {
        let now = self.clock.now();
        let pending = self
            .lock()
            .plans
            .remove(id)
            .ok_or_else(GuiError::plan_unknown)?;
        if now.duration_since(pending.made) > PLAN_LIFETIME {
            return Err(GuiError::plan_expired());
        }
        Ok(pending.request)
    }

    /// Drops a plan the user cancelled. Unknown ids are not an error: the plan is gone either
    /// way.
    pub fn discard(&self, id: &PlanId) {
        self.lock().plans.remove(id);
    }

    pub fn len(&self) -> usize {
        self.lock().plans.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A clock the tests move by hand.
#[cfg(test)]
#[derive(Clone)]
pub(crate) struct ManualClock {
    start: Instant,
    offset_ms: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

#[cfg(test)]
impl ManualClock {
    pub(crate) fn new() -> Self {
        Self {
            start: Instant::now(),
            offset_ms: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }

    pub(crate) fn advance(&self, by: Duration) {
        self.offset_ms
            .fetch_add(by.as_millis() as u64, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(test)]
impl Clock for ManualClock {
    fn now(&self) -> Instant {
        self.start + Duration::from_millis(self.offset_ms.load(std::sync::atomic::Ordering::SeqCst))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;

    fn store() -> (PlanStore<&'static str, ManualClock>, ManualClock) {
        let clock = ManualClock::new();
        (PlanStore::with_clock(clock.clone()), clock)
    }

    #[test]
    fn a_plan_runs_once_and_only_once() {
        let (store, _) = store();
        let id = store.insert("read F190");

        assert_eq!(store.take(&id), Ok("read F190"));
        assert_eq!(store.take(&id).unwrap_err().kind, ErrorKind::PlanUnknown);
        assert!(store.is_empty());
    }

    #[test]
    fn an_unknown_or_made_up_id_is_refused() {
        let (store, _) = store();
        store.insert("x");

        let error = store.take(&PlanId::from_text("0000")).unwrap_err();
        assert_eq!(error.kind, ErrorKind::PlanUnknown);
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn a_plan_expires_after_its_lifetime_and_is_then_gone() {
        let (store, clock) = store();
        let id = store.insert("x");
        clock.advance(PLAN_LIFETIME);
        // Exactly at the limit the plan is still good.
        let still_good = store.insert("y");
        assert_eq!(store.take(&still_good), Ok("y"));

        let id2 = store.insert("z");
        clock.advance(PLAN_LIFETIME + Duration::from_millis(1));
        assert_eq!(store.take(&id2).unwrap_err().kind, ErrorKind::PlanExpired);
        assert_eq!(store.take(&id2).unwrap_err().kind, ErrorKind::PlanUnknown);
        // The first plan is past its lifetime too.
        assert_eq!(store.take(&id).unwrap_err().kind, ErrorKind::PlanExpired);
    }

    #[test]
    fn a_discarded_plan_cannot_be_run() {
        let (store, _) = store();
        let id = store.insert("x");

        store.discard(&id);

        assert_eq!(store.take(&id).unwrap_err().kind, ErrorKind::PlanUnknown);
        store.discard(&id); // discarding again is not an error
    }

    #[test]
    fn ids_are_distinct_and_not_a_count() {
        let (store, _) = store();
        let ids: Vec<PlanId> = (0..8).map(|_| store.insert("x")).collect();

        let mut unique: Vec<&str> = ids.iter().map(PlanId::as_str).collect();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), 8);
        assert!(ids.iter().all(|id| id.as_str().len() == 32));
        assert!(
            ids.iter()
                .all(|id| !id.as_str().starts_with("0000000000000000"))
        );
    }

    #[test]
    fn the_store_is_bounded_and_drops_the_oldest_plan() {
        let (store, clock) = store();
        let first = store.insert("first");
        for _ in 1..MAX_PENDING_PLANS {
            clock.advance(Duration::from_millis(1));
            store.insert("later");
        }
        assert_eq!(store.len(), MAX_PENDING_PLANS);

        clock.advance(Duration::from_millis(1));
        let newest = store.insert("newest");

        assert_eq!(store.len(), MAX_PENDING_PLANS);
        assert_eq!(store.take(&first).unwrap_err().kind, ErrorKind::PlanUnknown);
        assert_eq!(store.take(&newest), Ok("newest"));
    }
}
