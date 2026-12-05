//! Named points in the server where a test can make a step fail or stop, to show what a crash or a race in that
//! window does. Nothing is armed in a running server: each check is one lookup in an empty map.
//!
//! A test arms a point by its name (which carries an id of its own, like `jobs.schedule:<id>`, so tests running at
//! once don't trip each other's) and the server hits it once:
//! - `fail(name)`: the next `failed(name)` there is true, and the code there returns an error as a crash would.
//! - `pause(name)`: the next `paused(name).await` there waits until the test releases it.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll, Waker};

enum Armed {
    Fail(Arc<AtomicBool>),
    Pause(Arc<Gate>),
}

fn points() -> &'static Mutex<HashMap<String, Armed>> {
    static P: OnceLock<Mutex<HashMap<String, Armed>>> = OnceLock::new();
    P.get_or_init(Default::default)
}

/// A point armed to fail: `hit()` says whether the server went through it.
pub struct Failing(Arc<AtomicBool>);

impl Failing {
    pub fn hit(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Arms `name` to fail once.
pub fn fail(name: &str) -> Failing {
    let hit = Arc::new(AtomicBool::new(false));
    points().lock().unwrap().insert(name.to_string(), Armed::Fail(hit.clone()));
    Failing(hit)
}

/// Whether the code at `name` should fail now (once, if a test armed it).
pub fn failed(name: &str) -> bool {
    let mut p = points().lock().unwrap();
    if p.is_empty() || !matches!(p.get(name), Some(Armed::Fail(_))) {
        return false;
    }
    if let Some(Armed::Fail(hit)) = p.remove(name) {
        hit.store(true, Ordering::SeqCst);
    }
    true
}

/// Where a paused point is: reached by the server, released by the test.
pub struct Gate {
    reached: AtomicBool,
    released: AtomicBool,
    waker: Mutex<Option<Waker>>,
}

impl Gate {
    /// Whether the server is waiting there (or has been).
    pub fn reached(&self) -> bool {
        self.reached.load(Ordering::SeqCst)
    }

    /// Lets the server go on.
    pub fn release(&self) {
        self.released.store(true, Ordering::SeqCst);
        if let Some(w) = self.waker.lock().unwrap().take() {
            w.wake();
        }
    }
}

/// Arms `name` to stop the server there once, until the gate is released.
pub fn pause(name: &str) -> Arc<Gate> {
    let g = Arc::new(Gate { reached: AtomicBool::new(false), released: AtomicBool::new(false), waker: Mutex::new(None) });
    points().lock().unwrap().insert(name.to_string(), Armed::Pause(g.clone()));
    g
}

/// Waits here if a test paused `name` (once), until it releases it.
pub async fn paused(name: &str) {
    let gate = {
        let mut p = points().lock().unwrap();
        if p.is_empty() || !matches!(p.get(name), Some(Armed::Pause(_))) {
            return;
        }
        match p.remove(name) {
            Some(Armed::Pause(g)) => g,
            _ => return,
        }
    };
    gate.reached.store(true, Ordering::SeqCst);
    Released(gate).await
}

struct Released(Arc<Gate>);

impl Future for Released {
    type Output = ();
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut w = self.0.waker.lock().unwrap();
        if self.0.released.load(Ordering::SeqCst) {
            return Poll::Ready(());
        }
        *w = Some(cx.waker().clone());
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_is_hit_once() {
        let f = fail("t.fail:1");
        assert!(!failed("t.fail:other"));
        assert!(!f.hit());
        assert!(failed("t.fail:1"));
        assert!(f.hit());
        assert!(!failed("t.fail:1"), "once");
    }

    #[test]
    fn a_pause_waits_for_its_release() {
        let g = pause("t.pause:1");
        let fut = paused("t.pause:1");
        let mut fut = Box::pin(fut);
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        assert!(fut.as_mut().poll(&mut cx).is_pending());
        assert!(g.reached());
        assert!(fut.as_mut().poll(&mut cx).is_pending());
        g.release();
        assert!(fut.as_mut().poll(&mut cx).is_ready());
        // not armed any more: passes straight through
        let mut again = Box::pin(paused("t.pause:1"));
        assert!(again.as_mut().poll(&mut cx).is_ready());
    }
}
