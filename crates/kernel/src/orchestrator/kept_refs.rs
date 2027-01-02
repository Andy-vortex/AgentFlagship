//! What members committed themselves, put under `refs/agentoffice/kept/…` before a rework deleted their branches
//! (`Worktrees::cleanup_preserving`): what is told of it, and what becomes of it.
//!
//! - What is told is what is there then. The refs in the repository say what there is; the list in the record of the run
//!   (`KEPT_REFS`) says which try each is of. One that is on record and not there is told as gone, one that is there and not
//!   on record (the kernel ended in between) is told all the same.
//! - A thread says only that something was kept, never where: its text stays when the ref goes. Where it is and how to get
//!   it is for the message at the end of the run and for the recovery card, which look first.
//! - Only a merge deletes them, and that takes back what was said of them before ([`merged`]). A run that ended with no
//!   change has merged nothing.
//! - Every command names its repository, so it works in any folder, and none touches what is checked out anywhere: a
//!   candidate that waits for its merge or write-back has to stay as it is.

use std::path::Path;

use serde_json::{Value, json};

use super::managed::{Run, emit, update_thread};
use super::text::js_head;
use super::{runs, store};
use crate::local::work::LOCAL_FOLDER;
use crate::logging;
use crate::server::Shared;
use crate::worktree::{self, Answers, Context, Left, Still};

/// Of a run: `[{attempt, attemptId, taskId, ref, sha}]`. It only grows ([`union`]).
pub const KEPT_REFS: &str = "keptRefs";
/// Of an entry that was looked for: it is not in the repository. Never stored.
const GONE: &str = "gone";
/// Of a run that was looked at: why it is not known what is there. Never stored.
const UNSURE: &str = "keptUnsure";

/// What the thread of a task that is done again says of the commit its member had made.
pub const REWORK_NOTE: &str = "上一次提交的内容当时另存过一份：合入以后会自动清掉；没有合入的话，在哪、怎么取回写在这一轮的收尾消息里。";

/// Behind the name of a ref that a merge deleted, wherever it was told.
const TAKEN_BACK: &str = "（已随合入清理，取回命令不再可用）";

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn arr(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// Both lists as one, each ref once.
pub fn union(earlier: &Value, later: &Value) -> Vec<Value> {
    let mut all: Vec<Value> = Vec::new();
    for one in arr(earlier).iter().chain(arr(later)) {
        match all.iter_mut().find(|a| a["ref"] == one["ref"]) {
            Some(known) => *known = one.clone(),
            None => all.push(one.clone()),
        }
    }
    all
}

/// Puts one more on the record of the run.
pub fn note(run: &mut Run, entry: Value) {
    let known = run.evidence.get(KEPT_REFS).cloned().unwrap_or_default();
    run.evidence.insert(KEPT_REFS.into(), json!(union(&known, &json!([entry]))));
}

/// Whether a try of the run may have left a ref that is not on record: it was sent back, or nobody stored how it ended.
fn may_have_more(run: &Value) -> bool {
    arr(&run["attempts"]).iter().any(|a| a["receipt"].is_null() || a["receipt"] == "NEEDS_REWORK")
}

/// What [`kept_refs_note`] tells of, looked at now. `run`: a stored run, or the snapshot of one at work.
pub async fn look(state: &Shared, run_id: &str, run: &Value) -> Value {
    let id = run_id.to_string();
    let stored = match state.db.call(move |conn| runs::get_run(conn, &id)).await {
        Ok(stored) => stored.unwrap_or_default(),
        Err(e) => {
            logging::warn("WORKTREE", "没能读取保留提交的记录，只看仓库里有什么", json!({"run": run_id, "error": e.message}));
            Value::Null
        }
    };
    let mut known = union(&stored[KEPT_REFS], &run[KEPT_REFS]);
    let mut seen = json!({});
    for key in ["workspace", "workspaceKey", "targetKind", "tasks"] {
        seen[key] = run[key].clone();
    }
    if known.is_empty() && !may_have_more(run) {
        return seen;
    }
    let (answers, repository) = (Answers::never_reused(), Path::new(s(run, "workspace")));
    match answers.refs_under(repository, &worktree::kept_ref_prefix(run_id)).await {
        Ok(there) => {
            for one in &mut known {
                one[GONE] = json!(!there.iter().any(|name| one["ref"] == name.as_str()));
            }
            for name in there {
                if known.iter().any(|one| one["ref"] == name.as_str()) {
                    continue;
                }
                let sha = match answers.tip(repository, &name).await {
                    Ok(Some(sha)) => json!(sha),
                    Ok(None) => continue,
                    Err(silent) => {
                        logging::warn("WORKTREE", "没能读取一份保留提交的编号", json!({"ref": name, "error": silent.to_string()}));
                        Value::Null
                    }
                };
                let of = arr(&run["attempts"]).iter().find(|a| worktree::kept_ref_name(run_id, s(a, "id")) == name);
                let of = of.cloned().unwrap_or_default();
                let call = arr(&run["calls"]).iter().find(|c| c["id"].is_string() && c["id"] == of["id"]);
                let attempt = call.map_or(Value::Null, |c| c["attempt"].clone());
                known.push(json!({"attempt": attempt, "attemptId": of["id"], "taskId": of["taskId"], "ref": name, "sha": sha}));
            }
        }
        Err(silent) => {
            logging::warn("WORKTREE", "没能核对保留的成员提交还在不在", json!({"run": run_id, "error": silent.to_string()}));
            seen[UNSURE] = json!(silent.to_string());
        }
    }
    seen[KEPT_REFS] = json!(known);
    seen
}

/// Whether some of it was seen to be there.
pub fn any_there(looked: &Value) -> bool {
    looked[UNSURE].is_null() && arr(&looked[KEPT_REFS]).iter().any(|one| one[GONE] != true)
}

/// All that is told of the kept commits of a run, shared by `finish.rs`, `recovery.rs` and `recovery_ops.rs`. `looked`:
/// what [`look`] found.
pub fn kept_refs_note(looked: &Value) -> Option<String> {
    let all: Vec<&Value> = arr(&looked[KEPT_REFS]).iter().filter(|one| !s(one, "ref").is_empty()).collect();
    let (gone, there): (Vec<&Value>, Vec<&Value>) = all.into_iter().partition(|one| one[GONE] == true);
    let name = |at: usize, one: &Value| {
        let attempt = one["attempt"].as_i64().map_or_else(|| format!("另存的第 {} 份", at + 1), |n| format!("第 {n} 次尝试"));
        let tasks = arr(&looked["tasks"]);
        let title = tasks.iter().find(|t| tasks.len() > 1 && t["id"] == one["taskId"]).map(|t| format!("（“{}”）", s(t, "title")));
        let sha = match js_head(s(one, "sha"), 12) {
            "" => String::new(),
            sha => format!("（提交 `{sha}`）"),
        };
        format!("{attempt}{}：引用 `{}`{sha}", title.unwrap_or_default(), s(one, "ref"))
    };
    let mut lines = Vec::new();
    if !there.is_empty() {
        let local = looked["targetKind"] == LOCAL_FOLDER;
        let ways: Vec<Ways> = there.iter().map(|one| Ways::of(looked, s(one, "ref"), cfg!(windows))).collect();
        let place = if local { "，在程序的内部副本里，不在你的文件夹里" } else { "" };
        let what = match (local, ways.iter().all(|w| w.folder)) {
            (true, true) => "取回命令把它放进你的文件夹旁边的一个新文件夹，不动内部副本里已有的成果",
            (true, false) => "取回命令在内部副本里新建一个分支，不动内部副本里已有的成果",
            (false, _) => "取回命令只新建一个分支，不切换你现在的分支",
        };
        let shell = if ways.iter().any(|w| w.only_powershell) { "；命令请在 PowerShell 里运行" } else { "" };
        lines.push(match looked[UNSURE].as_str() {
            None => format!("本轮重做前保留了 {} 份成员自己提交过的内容（不在常规分支列表里{place}；{what}{shell}）：", there.len()),
            Some(why) => format!(
                "记录里本轮重做前保留了 {} 份成员自己提交过的内容，但是{why}，没能核对现在还在不在（不在常规分支列表里{place}；{what}{shell}）：",
                there.len()
            ),
        });
        for (at, (one, ways)) in there.iter().zip(&ways).enumerate() {
            lines.push(format!("- {}，取回：{}，不要了可删：{}", name(at, one), code(&ways.get), code(&ways.delete)));
        }
    }
    if !gone.is_empty() {
        lines.push(format!("另有 {} 份当时另存过，现在仓库里已经没有它的引用了（可能被删掉了）：", gone.len()));
        lines.extend(gone.iter().enumerate().map(|(at, one)| format!("- {}", name(at, one))));
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Where the reviewed result of a run is that nothing writes or merges, and how its user gets it. As far as the record
/// goes: for the end of a run, which has just left it there.
pub fn candidate_note(run: &Value) -> String {
    let branch = s(run, "candidateBranch");
    placed(run, &format!("候选分支 `{branch}`（提交 `{}`）", js_head(s(run, "candidateSha"), 12)), branch)
}

/// The words of its card in the recovery list, and of the refusal when something else than its end is asked for.
pub async fn card_without_plan(answers: &Answers, run: &Value) -> String {
    let local = run["targetKind"] == LOCAL_FOLDER;
    let (told, place) = (super::recovery_state::told_without_plan(local), candidate_now(answers, run).await);
    let here = if local { "写回" } else { "合入" };
    format!("已通过复核。{told}在这里也不能{here}。{place}取用后可以点“{}”收掉这一轮。", crate::local::publish::BTN_END)
}

/// [`candidate_note`], looked at now: its user may have deleted the branch, or gone on with it.
/// Nothing of its folder, which the end of the run puts away.
pub(super) async fn candidate_now(answers: &Answers, run: &Value) -> String {
    let (branch, sha) = (s(run, "candidateBranch"), s(run, "candidateSha"));
    let found = answers.tip(Path::new(s(run, "workspace")), &format!("refs/heads/{branch}")).await;
    match found {
        Ok(Some(tip)) if tip == sha => candidate_note(run),
        // The commit that was reviewed is still below it, or Git keeps it for a while: asked for by its own name.
        Ok(Some(_)) => placed(run, &format!("提交 `{sha}`（候选分支 `{branch}` 后来变过，现在指着别的提交）"), sha),
        Ok(None) => format!("候选分支 `{branch}` 已经不在了（可能被删掉了），复核过的那一份是提交 `{sha}`。"),
        Err(silent) => format!("成果留在候选分支 `{branch}`（提交 `{}`），但是{silent}，没能核对现在还在不在。", js_head(sha, 12)),
    }
}

/// `at`: what the result is called, `name`: what Git knows it by.
fn placed(run: &Value, at: &str, name: &str) -> String {
    let (repository, windows) = (Path::new(s(run, "workspace")), cfg!(windows));
    if run["targetKind"] != LOCAL_FOLDER {
        let look = command(repository, &format!("diff {}...{name}", s(run, "originalSha")));
        let merge = command(repository, &format!("merge {name}"));
        return format!("成果在这个项目的{at}。先看改动：{look}；要用上它，合进项目现在所在的分支：{merge}。");
    }
    let ways = Ways::of(run, name, windows);
    let what = match ways.folder {
        true => "要用上它，把它取到你的文件夹旁边的一个新文件夹，不动你的文件夹",
        false => "要用上它，先在内部副本里给它建一个分支，不动你的文件夹",
    };
    let shell = if ways.only_powershell { "（在 PowerShell 里运行）" } else { "" };
    format!("成果在程序的内部副本里，不在你的文件夹里：{at}。{what}。取回：{}{shell}。", code(&ways.get))
}

/// The commands for one ref, to be pasted as they are.
struct Ways {
    get: String,
    delete: String,
    /// `get` makes a folder with the files, and not a branch.
    folder: bool,
    only_powershell: bool,
}

impl Ways {
    /// On a Git project a branch is what its user can go on with. On a local folder the repository is one they never see: a
    /// folder with the files is. Both are named after the run and the try, so the next one does not find the name taken; for
    /// a candidate its branch has a name of its own at its end.
    fn of(run: &Value, reference: &str, windows: bool) -> Ways {
        let (at, mut only_powershell) = in_repository(s(run, "workspace"), windows);
        let parts = if reference.starts_with("refs/") { 2 } else { 1 };
        let ends: Vec<&str> = reference.rsplit('/').take(parts).filter_map(|part| part.rsplit('-').next()).collect();
        let tag = ends.into_iter().rev().collect::<Vec<_>>().join("-");
        // A commit is named by all of its digits.
        let tag = if parts == 1 { js_head(&tag, 12) } else { &tag };
        let own = Path::new(s(run, "workspaceKey"));
        let beside = own.parent().zip(own.file_name()).filter(|_| run["targetKind"] == LOCAL_FOLDER);
        let get = match beside {
            Some((parent, name)) => {
                let new = parent.join(format!("{}-取回-{tag}", name.to_string_lossy()));
                let (new, only) = quoted(&new.to_string_lossy(), windows);
                only_powershell |= only;
                format!("{at} worktree add --detach {new} {reference}")
            }
            None => format!("{at} branch recovered-{tag} {reference}"),
        };
        Ways { get, delete: format!("{at} update-ref -d {reference}"), folder: beside.is_some(), only_powershell }
    }
}

/// `git` in this repository, from whatever folder it is typed; and whether that is for PowerShell only.
fn in_repository(repository: &str, windows: bool) -> (String, bool) {
    let (path, only) = quoted(repository, windows);
    let at = if repository.is_empty() { String::new() } else { format!(" -C {path}") };
    (format!("git{at}"), only)
}

/// [`in_repository`] with `rest`, as it stands in a text.
pub fn command(repository: &Path, rest: &str) -> String {
    let (at, only) = in_repository(&repository.to_string_lossy(), cfg!(windows));
    format!("{}{}", code(&format!("{at} {rest}")), if only { "（在 PowerShell 里运行）" } else { "" })
}

/// A path as one word of a command, and whether only PowerShell reads it so.
///
/// On Windows, where it is pasted into PowerShell, cmd or Git Bash: between double quotes, with `/`, which all three hand on
/// as it is. (A file name there has no `"`.) What PowerShell would still read inside of them, `$`, a backtick and the
/// curly double quotes it takes for plain ones, needs its single quotes, where each single quote is written twice; cmd
/// knows none of that. Cmd puts in the value of a `%name%` also between quotes, and there is no way to write that.
/// Elsewhere, for a POSIX shell: single quotes, and `'\''` for one inside.
fn quoted(path: &str, windows: bool) -> (String, bool) {
    if !windows {
        return (format!("'{}'", path.replace('\'', r"'\''")), false);
    }
    let path = path.replace('\\', "/");
    if !path.contains(['$', '`', '“', '”', '„']) {
        let only = path.contains('%');
        return (format!("\"{path}\""), only);
    }
    let twice = |c: char| if ['\'', '‘', '’', '‚', '‛'].contains(&c) { vec![c, c] } else { vec![c] };
    (format!("'{}'", path.chars().flat_map(twice).collect::<String>()), true)
}

/// As code in Markdown, also with a backtick in it.
fn code(command: &str) -> String {
    if command.contains('`') { format!("`` {command} ``") } else { format!("`{command}`") }
}

pub(super) async fn append_kept_refs(state: &Shared, run: &Value, preview: &mut Value) {
    if let Some(kept) = kept_refs_note(&look(state, s(run, "runId"), run).await) {
        preview["reason"] = json!(format!("{}\n{kept}", s(preview, "reason")));
    }
}

/// The line of a task that is not done again, since what its last try left could not be put away: what is where, as it was
/// found after that. `pinned`: the ref and its commit.
pub fn not_put_away(ctx: &Context, why: &str, pinned: Option<&(String, String)>, left: Left, local: bool) -> String {
    let dir = ctx.execution_path.display();
    let branch = ctx.branch_name.as_deref().unwrap_or_default();
    let of_branch = match left.branch {
        _ if branch.is_empty() => None,
        Still::Whole | Still::Part => Some(format!("分支 `{branch}` 还在")),
        Still::Gone => None,
        Still::Unknown => Some(format!("分支 `{branch}` 还在不在、是什么内容，git 没有说清")),
    };
    let of_ref = pinned.map(|(name, tip)| format!("引用 `{name}`（提交 `{}`）", js_head(tip, 12)));
    let copy =
        if local { format!("（分支和引用都在内部副本 `{}` 里）", ctx.workspace_path.display()) } else { String::new() };
    let so = format!("无法安全清理上一次的工作树，未自动重做：{why}。");
    if left.folder == Still::Whole {
        let on = if branch.is_empty() || left.branch == Still::Gone { String::new() } else { format!("（分支 `{branch}`）") };
        let also = of_ref.map(|r| format!("提交过的内容同时已另存在{r}。{copy}")).unwrap_or_default();
        return format!("{so}上一次的改动原样留在工作树 `{dir}`{on}，请人工核对。{also}");
    }
    let folder = match left.folder {
        Still::Gone => format!("上一次的工作树目录 `{dir}` 已经删掉了，里面如果有没提交的改动，也一起没了。"),
        Still::Part => format!("上一次的工作树目录 `{dir}` 没能删完，里面剩下的可能不全。"),
        _ => format!("上一次的工作树目录 `{dir}` 现在看不了，不知道里面还剩什么。"),
    };
    let committed = match (of_ref, of_branch) {
        (Some(r), Some(b)) => format!("成员提交过的内容没有丢：已另存在{r}，{b}。{copy}"),
        (Some(r), None) => format!("成员提交过的内容没有丢：已另存在{r}。{copy}"),
        (None, Some(b)) => format!("{b}。{copy}"),
        (None, None) => String::new(),
    };
    format!("{so}{folder}{committed}请人工核对。")
}

/// The run is merged: its refs go, and with them what was said of them. The one place where they are deleted, for all the
/// ways a merge is recorded. What could not be deleted is still there, and what was said of it stays.
pub async fn merged(state: &Shared, session_id: &str, run_id: &str, repository: &Path) {
    let id = run_id.to_string();
    let known = match state.db.call(move |conn| runs::get_run(conn, &id)).await {
        Ok(run) => run.map(|run| arr(&run[KEPT_REFS]).iter().map(|one| s(one, "ref").to_string()).collect()).unwrap_or_default(),
        Err(e) => {
            logging::warn("WORKTREE", "没能读取保留提交的记录", json!({"run": run_id, "error": e.message}));
            Vec::new()
        }
    };
    let Some(dropped) = worktree::drop_kept_refs(repository, run_id).await else { return };
    let mut gone = dropped.gone;
    gone.extend(known.into_iter().filter(|name| !name.is_empty() && !dropped.stay.contains(name)));
    gone.sort();
    gone.dedup();
    if gone.is_empty() {
        return;
    }
    let sid = session_id.to_string();
    let taken_back = state.db.call(move |conn| {
        let tx = conn.transaction()?;
        let (mut messages, mut threads) = (Vec::new(), Vec::new());
        {
            let mut told = tx.prepare("SELECT id, content FROM messages WHERE session_id = ? AND instr(content, 'refs/agentoffice/kept/') > 0")?;
            let rows = told.query_map([&sid], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
            for row in rows {
                let (id, content) = row?;
                if let Some(content) = without(&content, &gone) {
                    messages.push((id, content));
                }
            }
            let mut told = tx.prepare(
                "SELECT id FROM thread_nodes WHERE session_id = ?
                 AND instr(coalesce(latest_line, '') || coalesce(rework_reason, '') || coalesce(receipt_json, ''), 'refs/agentoffice/kept/') > 0",
            )?;
            for id in told.query_map([&sid], |row| row.get::<_, String>(0))? {
                threads.extend(runs::get_thread(&tx, &id?)?);
            }
        }
        let mut changed = Vec::new();
        for (id, content) in messages {
            changed.extend(store::update_message(&tx, &id, store::MessagePatch { content: Some(content), ..Default::default() })?);
        }
        tx.commit()?;
        Ok((changed, threads, gone))
    });
    let (messages, threads, gone) = match taken_back.await {
        Ok(changed) => changed,
        Err(e) => {
            let detail = json!({"run": run_id, "error": e.message});
            return logging::warn("WORKTREE", "保留的提交已随合入清理，之前写着怎么取回的话没能改过来", detail);
        }
    };
    for message in messages {
        emit(state, "MESSAGE_UPDATED", "message", message);
    }
    for thread in threads {
        let mut patch = json!({});
        for key in ["latestLine", "reworkReason"] {
            if let Some(text) = without(s(&thread, key), &gone) {
                patch[key] = json!(text);
            }
        }
        if let Some(text) = without(s(&thread["receipt"], "summary"), &gone) {
            patch["receipt"] = thread["receipt"].clone();
            patch["receipt"]["summary"] = json!(text);
        }
        if patch.as_object().is_some_and(|p| !p.is_empty()) {
            update_thread(state, s(&thread, "id"), patch).await;
        }
    }
}

/// `text` with every one of the refs `gone` marked as such; none when there is nothing to change.
fn without(text: &str, gone: &[String]) -> Option<String> {
    let mut out = text.to_string();
    for name in gone {
        let told = format!("引用 `{name}`");
        let marked = format!("{told}{TAKEN_BACK}");
        // Once is enough: this may be done again after a restart.
        out = out.replace(&marked, &told).replace(&told, &marked);
    }
    (out != text).then_some(out)
}

#[cfg(test)]
#[path = "kept_refs_tests.rs"]
pub(super) mod tests;
