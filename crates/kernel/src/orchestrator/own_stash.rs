//! Whether a member put its changes into the stash. All work trees of a repository share one, and the user and the other
//! members use it meanwhile: that it changed says nothing of who did it.

use serde_json::json;

use super::kept_refs::command;
use crate::logging;
use crate::worktree::{Answers, Context, NoAnswer};

/// Why the delivery of this member is not looked at: some of its changes are in the stash. `before`: the last entry when
/// the member was started.
///
/// Git itself writes the branch it was on into every stash (`WIP on <branch>: …`, `On <branch>: …`), and the branch of a
/// member is checked out nowhere else, for Git allows that once. Its first parent would not tell: members and the user
/// often are at the same commit.
///
/// What cannot be told is not held against the member, and its work is checked as ever: a stash it made elsewhere (on no
/// branch, in another folder, or put there by `git stash store` under a commit of its own), one it took away, and any when
/// the entry from before is gone, so that nobody knows which are new, or when Git does not answer. The other way round
/// it is wrong only about somebody who writes the member's branch into such a commit by hand.
pub async fn stashed(ctx: &Context, before: Option<&str>) -> Option<String> {
    match new_entry(ctx, before).await {
        Ok(found) => found.map(|at| {
            let folder = ctx.execution_path.display();
            let look = command(&ctx.workspace_path, "stash list");
            format!(
                "成员在执行期间用 git stash 把自己的改动存了起来（`git stash list` 里的 `stash@{{{at}}}`，查看：{look}），已停止核验且未自动重做，工作树 `{folder}` 原样保留，请人工核对。"
            )
        }),
        Err(silent) => {
            let detail = json!({"path": ctx.execution_path, "error": silent.to_string()});
            logging::warn("WORKTREE", "没能核对成员有没有用过 git stash，照常核验交付", detail);
            None
        }
    }
}

/// The place in the list of the newest entry since `before` that was made on the branch of this member.
async fn new_entry(ctx: &Context, before: Option<&str>) -> Result<Option<usize>, NoAnswer> {
    let Some(branch) = ctx.branch_name.as_deref().filter(|b| !b.is_empty()) else { return Ok(None) };
    let (answers, dir) = (Answers::never_reused(), &ctx.execution_path);
    let now = answers.tip(dir, "refs/stash").await?;
    if now.is_none() || now.as_deref() == before {
        return Ok(None);
    }
    let entries = answers.stashes(dir).await?;
    let new = match before {
        None => entries.len(),
        Some(before) => match entries.iter().position(|(id, _)| id == before) {
            Some(at) => at,
            None => return Ok(None),
        },
    };
    let own = [format!("WIP on {branch}: "), format!("On {branch}: ")];
    Ok(entries[..new].iter().position(|(_, said)| own.iter().any(|own| said.starts_with(own.as_str()))))
}
