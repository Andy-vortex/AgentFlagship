//! What a copy without a project has that may exist nowhere else, asked of the copy itself. The database is
//! no witness here: it was lost or replaced, or the copy would still have its project. Only reads.
//!
//! The base is the branch `main` of the copy: what a run changed gets there only once it is in the user's folder
//! (`publish`). Whatever git cannot tell, for whatever reason, counts as something: a warning too, since git leaves out
//! what it warns about and still ends well (a branch file cut off by a power failure is one).

use std::path::Path;
use std::time::Duration;

use super::files;
use crate::worktree;

const LIMIT: Duration = Duration::from_secs(60);
const BASE: &str = "refs/heads/main";
const NAMED: usize = 5;
/// Git answers in the user's language otherwise, and some of the answers are taken apart here.
const PLAIN: &[(&str, &str)] = &[("LC_ALL", "C"), ("LANGUAGE", "C")];

/// The repository is named, as `mirror::git` does, and not even its index is refreshed.
pub(super) async fn git(mirror: &Path, args: &[&str]) -> Result<String, String> {
    let git_dir = format!("--git-dir={}", mirror.join(".git").to_string_lossy());
    let work_tree = format!("--work-tree={}", mirror.to_string_lossy());
    let mut argv = vec!["--no-optional-locks", "--no-replace-objects", git_dir.as_str(), work_tree.as_str()];
    argv.extend_from_slice(args);
    let out = worktree::git_with_env(mirror, &argv, LIMIT, PLAIN).await;
    if out.ok && out.stderr.trim().is_empty() {
        return Ok(out.stdout);
    }
    let said = out.stderr.lines().find(|line| !line.trim().is_empty()).unwrap_or("没有说明").trim();
    Err(format!("git 答不出里面有没有没写回的成果（{}：{}）", args[0], said.chars().take(200).collect::<String>()))
}

fn some(names: &[&str]) -> String {
    let more = if names.len() > NAMED { format!(" 等 {} 个", names.len()) } else { String::new() };
    format!("{}{more}", names.iter().take(NAMED).copied().collect::<Vec<_>>().join("、"))
}

/// Commits that `main` does not have, by whatever still leads to them: branches and every other ref, the stash,
/// what the refs were before, and the heads of work trees, also of those whose folder is gone.
pub(super) async fn commits(mirror: &Path) -> Result<Vec<String>, String> {
    for dir in [mirror, &mirror.join(".git")] {
        match files::stands(dir) {
            Ok(true) => {}
            Ok(false) => return Err("里面没有能问的 git 仓库，没法确认有没有没写回的成果".into()),
            Err(error) => return Err(format!("里面的 git 仓库位置不对，没法确认有没有没写回的成果（{error}）")),
        }
    }
    let on = git(mirror, &["symbolic-ref", "HEAD"]).await?;
    if on.trim() != BASE {
        return Err(format!("里面的 git 仓库现在停在 {}，不在主线 main 上，没法比较", on.trim()));
    }
    let refs = git(mirror, &["for-each-ref", "--format=%(refname)", "--no-merged=HEAD"]).await?;
    let (stashed, branches): (Vec<&str>, Vec<&str>) = refs.lines().filter(|l| !l.is_empty()).partition(|name| *name == "refs/stash");
    let mut found = Vec::new();
    if !branches.is_empty() {
        let names: Vec<&str> = branches.iter().map(|name| name.strip_prefix("refs/heads/").unwrap_or(name)).collect();
        found.push(format!("有分支上的改动没有并进主线：{}", some(&names)));
    }
    if !stashed.is_empty() {
        found.push("有用 git stash 存起来的改动".into());
    }
    // Also when nothing was found: this one fails where the one above only leaves a broken ref out.
    let others = git(mirror, &["rev-list", "--max-count=1", "--all", "--reflog", "--not", "HEAD"]).await?;
    if found.is_empty() && !others.trim().is_empty() {
        found.push(format!("有提交没有并进主线：{}", others.trim().chars().take(12).collect::<String>()));
    }
    Ok(found)
}

/// All of it: [`commits`], commits nothing leads to any more, and files that no commit has.
pub(super) async fn look(mirror: &Path) -> Result<Vec<String>, String> {
    let mut found = commits(mirror).await?;
    // Also says whether everything the refs need is there.
    let loose = git(mirror, &["fsck", "--unreachable", "--connectivity-only", "--no-progress"]).await?;
    // Contents and folder lists are left behind by every ordinary import; a commit is not.
    let ordinary = |line: &str| ["unreachable blob ", "unreachable tree "].iter().any(|start| line.starts_with(start));
    if let Some(line) = loose.lines().find(|line| !line.is_empty() && !ordinary(line)) {
        found.push(format!("有已经没有分支指着的提交：{}", line.trim_start_matches("unreachable ").chars().take(24).collect::<String>()));
    }
    // An import copies no ignored file, so one that is there came later.
    let status = git(mirror, &["status", "--porcelain=v1", "-z", "--no-renames", "--untracked-files=all", "--ignored"]).await?;
    let changed: Vec<&str> = status.split('\0').filter_map(|entry| entry.get(3..)).collect();
    if !changed.is_empty() {
        found.push(format!("有改过但没提交，或者没有记录过的文件：{}", some(&changed)));
    }
    Ok(found)
}
