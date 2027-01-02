//! Whose plan it is. A run is recorded for the supervisor who wrote its plan, and reviewed by who leads the session
//! when it begins. When those are two, the record never agrees with the review, and a result that was paid for and
//! passed cannot be merged. So no run begins with the plan of another supervisor than the one who leads now, and the
//! plan is not given to that one in silence either: the user has them plan anew, or has the author lead again.

use rusqlite::Connection;
use serde_json::Value;

use super::plans::display_name;
use super::store;
use crate::error::ApiResult;
use crate::server::AppState;

/// What the user can do about a card whose plan another supervisor wrote.
pub(super) const WAY_OUT: &str =
    "请在方案卡片上点“提出修改意见”，让现在的主控重新规划；想照这份方案做，就先把主控换回写它的那一位，再批准。";

/// That another one than `author` leads `session` now, by name and without a full stop; `None` when it is the author.
/// To be asked in the transaction that stores the record of the run.
pub(super) fn another(state: &AppState, conn: &Connection, session: &Value, author: &str) -> Option<String> {
    let leads = leads(session);
    if leads == author {
        return None;
    }
    // Only for the names: without them the ids say who it is.
    let agents = state.agents_in(conn, None).unwrap_or_default();
    let name = |id| display_name(&agents, id);
    Some(format!("这份方案是 {} 写的，现在的主控是 {}", name(author), name(leads)))
}

fn leads(session: &Value) -> &str {
    session["supervisorAgentId"].as_str().unwrap_or("claude")
}

/// Whether the approval of `card` is refused for that.
pub(super) fn is_of_another(session: &Value, card: &Value) -> bool {
    card["senderId"] != leads(session)
}

/// The refusal of an approval.
pub(super) fn refusal(why: &str) -> String {
    format!("没有派工：{why}。方案还在，没有开始。{WAY_OUT}")
}

/// Tells the conversation that the plan whose card was just stored does not begin, and why.
pub(super) fn tell(conn: &Connection, session_id: &str, why: &str) -> ApiResult<Value> {
    let text = format!("方案留在方案卡上，没有开始：{why}。{WAY_OUT}");
    store::add_message(conn, session_id, ("system", "派工"), "SYSTEM_EVENT", &text)
}
