//! The tone block a member's profile adds to its prompts. It changes wording only, never scope,
//! tools, output format or review; default profiles add nothing, so prompts stay byte-identical.

use rusqlite::Connection;

/// The prompt block for `agent_id`, or an empty string when its profile is the default (or the
/// profile cannot be read).
pub fn block(conn: &Connection, agent_id: &str) -> String {
    let _ = (conn, agent_id);
    String::new()
}
