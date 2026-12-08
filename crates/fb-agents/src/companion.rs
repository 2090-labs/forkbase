//! What a run changes beside the app's rows: Forkbase's agent memory (`/memory/v1`), which lives outside the run's
//! world. A run stages its memory changes; this crate tells the companion when the run is proposed (its rules can
//! hold it), merged (apply them), dropped (rejected, discarded, expired, a trial's end: forget them) and undone
//! (revert them). The memory service registers itself once at start (`Agents::set_companion`).

use serde_json::Value;
use std::future::Future;
use std::pin::Pin;

pub type Fut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What a run is, for the companion.
#[derive(Debug, Clone)]
pub struct RunInfo {
    pub id: String,
    pub status: String,
    /// The agent's name, when the run has one.
    pub agent: Option<String>,
    pub policy: String,
    /// The person the run acts for (`act_as` with their access token): its memory reads and writes are theirs only.
    pub person: Option<String>,
}

pub trait Companion: Send + Sync {
    /// Why the run's staged changes hold it under `rules` (none: they may merge with it).
    fn check<'a>(&'a self, run: &'a RunInfo, rules: &'a crate::actions::Rules) -> Fut<'a, Result<Vec<String>, String>>;
    /// The run merged: apply what it staged. Idempotent; what fails is retried by `sweep`.
    fn merged<'a>(&'a self, run: &'a str) -> Fut<'a, ()>;
    /// The run won't merge: forget what it staged.
    fn dropped<'a>(&'a self, run: &'a str) -> Fut<'a, ()>;
    /// What the run applied that changed again since (an undo without `skip_changed` stops on these).
    fn changed_since<'a>(&'a self, run: &'a str) -> Fut<'a, Result<Vec<String>, String>>;
    /// Reverts what the run applied (`skip_changed`: leaves what changed since): a summary for the undo's outcome.
    fn undo<'a>(&'a self, run: &'a str, skip_changed: bool) -> Fut<'a, Result<Value, String>>;
    /// Applies what merged runs staged and couldn't apply yet.
    fn sweep<'a>(&'a self) -> Fut<'a, ()>;
}
