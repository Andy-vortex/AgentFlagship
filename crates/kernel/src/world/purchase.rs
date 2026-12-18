//! `POST /api/world/purchases`: one IMMEDIATE transaction checks the request, the payer, the
//! idempotency key, the prerequisites and the balance, then writes the ledger entry and the owned
//! item together.

use rusqlite::Connection;
use serde_json::Value;

use crate::error::{ApiError, ApiResult};

/// Carries out `request` (a `PurchaseRequest`) and returns the `PurchaseResponse`. `known_agents`
/// is the current agent list (a member payer must be in it or have a profile or wallet).
pub fn purchase(conn: &mut Connection, request: &Value, known_agents: &[String]) -> ApiResult<Value> {
    let _ = (conn, request, known_agents);
    Err(ApiError::not_implemented())
}
