//! Exit confirmation of worker process trees (design `stage1-process-containment.md` 3.1–3.3).
//! Owned by K5; until then only the shutdown hook exists and it does nothing.

use crate::server::Shared;

/// Shutdown step 4 (design 3.5): every worker still confirming or unconfirmed gets a last forced
/// kill and member listing; survivors are written to the quarantine list, and every record is
/// marked finished so late exits, checks and timers no longer touch threads or clean up. `main`
/// calls it after the terminals and process groups were stopped and before the database closes.
///
/// Empty until K5.
pub async fn abandon_all(state: &Shared) {
    let _ = state;
}
