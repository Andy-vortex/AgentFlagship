//! What stays when the program clears away work trees of members: real repositories, real folders.

use std::collections::BTreeMap;
#[cfg(windows)]
use std::sync::Arc;
use std::sync::Mutex as StdMutex;

use super::super::leftovers::tests::{Place, commit, contents, leave, run};
use super::super::list::{Leftover, State};
use super::super::removing::meanwhile;
use super::super::started;
use super::super::unused::list_on_start;
use super::*;
use crate::worktree_quarantine::{Entry, Kind, path_key, tests::test_state};

const IGNORED: &str = "*.log\nbuilt/\n";

async fn place(label: &str) -> Place {
    let place = Place::new(label).await;
    fs::write(place.ws.join(".git/info/exclude"), IGNORED).unwrap();
    place
}

/// The entry of `dir` on the quarantine list.
async fn listed(place: &Place, dir: &Path) -> Option<Entry> {
    place.trees.quarantine_list().list().await.into_iter().find(|one| path_key(Path::new(one.path())) == path_key(dir))
}

/// What the list of leftovers says of `dir` after a start.
async fn leftover(place: &Place, dir: &Path) -> Option<Leftover> {
    let state = test_state(&place.data);
    list_on_start(&state, place.trees.clone(), tokio::spawn(async { Ok(vec![]) })).await.unwrap();
    state.db.close();
    let all = place.trees.list_of_leftovers().entries().unwrap();
    all.into_iter().find(|one| path_key(&one.path) == path_key(dir))
}

/// What is below `dir`, by the path from there. The `.git` of a work tree only names its registration.
fn below(dir: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let root = disk::literal(dir);
    contents(dir).into_iter().map(|(path, bytes)| (path.strip_prefix(&root).unwrap().to_path_buf(), bytes)).collect()
}

async fn tip(place: &Place, branch: &str) -> Option<String> {
    Answers::never_reused().tip(&place.ws, &format!("refs/heads/{branch}")).await.unwrap()
}

async fn clear(place: &Place, ctx: &Context, when: When) {
    match when {
        When::Collected => place.trees.cleanup_collected(ctx).await,
        When::Uncollected => place.trees.cleanup_uncollected(ctx).await,
    }
}

/// `dir` is there as it was, with its branch, and on both lists, which say `why`.
async fn stays(place: &Place, ctx: &Context, when: When, why: &str) {
    let (dir, branch) = (&ctx.execution_path, ctx.branch_name.as_deref().unwrap());
    let before = (below(dir), tip(place, branch).await);
    clear(place, ctx, when).await;
    assert_eq!((below(dir), tip(place, branch).await), before, "{when:?} {why}");
    let entry = listed(place, dir).await.unwrap_or_else(|| panic!("{when:?} {why}: not on the quarantine list"));
    assert_eq!((entry.kind(), entry.branch_name()), (Some("unsaved"), Some(branch)));
    assert!(entry.reason().contains(why), "{when:?} {why}: {}", entry.reason());
    let one = leftover(place, dir).await.unwrap_or_else(|| panic!("{when:?} {why}: not on the list of leftovers"));
    assert!(one.state == State::Left && one.why.contains(why), "{one:?}");
}

async fn goes(place: &Place, ctx: &Context, when: When) {
    clear(place, ctx, when).await;
    assert!(answers::absent(&ctx.execution_path), "{when:?} {:?}", listed(place, &ctx.execution_path).await);
    assert_eq!(tip(place, ctx.branch_name.as_deref().unwrap()).await, None);
    assert!(listed(place, &ctx.execution_path).await.is_none());
}

#[tokio::test]
async fn what_only_a_member_has_is_never_cleared_away() {
    let cases = [
        ("changed", "a.txt"),
        ("untracked", "deep/new.txt"),
        ("staged", "new.txt"),
        ("nested", "nested"),
        ("reset away", "有提交不在任何分支上"),
        ("detached", "有提交不在任何分支上"),
        ("committed", "有提交只在成员自己的分支"),
        ("own branch", "有提交只在成员自己的分支"),
        ("half done", "有做到一半的合并"),
        ("skipped", "有让 git 不要检查的文件"),
        ("locked", "git worktree lock"),
        ("broken index", "git 答不出"),
        ("no git", "它不是 git 工作树"),
    ];
    for when in [When::Collected, When::Uncollected] {
        let place = place("wc-stays").await;
        for (at, (case, why)) in cases.into_iter().enumerate() {
            let ctx = place.member("s1", &format!("t{at}")).await;
            leave(case, &place.ws, &ctx.execution_path).await;
            stays(&place, &ctx, when, why).await;
        }
    }
}

#[tokio::test]
async fn a_folder_with_nothing_of_its_own_goes_with_its_branch() {
    let place = place("wc-goes").await;
    for when in [When::Collected, When::Uncollected] {
        goes(&place, &place.member("s1", &format!("none-{when:?}")).await, when).await;
        // What it committed is in the candidate by then.
        let ctx = place.member("s1", &format!("merged-{when:?}")).await;
        commit(&ctx.execution_path, "work.txt").await;
        run(&place.ws, &["branch", "-f", "agentoffice/run-x-1", ctx.branch_name.as_deref().unwrap()]).await;
        goes(&place, &ctx, when).await;
    }
}

/// Files of a build, which git could not have delivered: after the delivery they are no reason to keep the folder.
#[tokio::test]
async fn only_ignored_files_go_after_the_delivery_and_stay_before_it() {
    let place = place("wc-ignored").await;
    let build = |ctx: &Context| {
        let built = ctx.execution_path.join("built");
        fs::create_dir(&built).unwrap();
        fs::write(built.join("x.bin"), b"only\0here\r\n").unwrap();
        fs::write(ctx.execution_path.join("out.log"), "x\n").unwrap();
    };
    let done = place.member("s1", "done").await;
    build(&done);
    goes(&place, &done, When::Collected).await;
    let stopped = place.member("s1", "stopped").await;
    build(&stopped);
    stays(&place, &stopped, When::Uncollected, "built/x.bin").await;
}

/// One more thing beside the ignored files, and one in them: a repository has commits of its own.
#[tokio::test]
async fn ignored_files_do_not_hide_what_else_is_there() {
    let place = place("wc-hidden").await;
    for (name, bare, why) in [("more", None, "a.txt"), ("plain", Some(false), "built/"), ("bare", Some(true), "built/")] {
        let ctx = place.member("s1", name).await;
        let built = ctx.execution_path.join("built");
        fs::create_dir(&built).unwrap();
        fs::write(built.join("x.bin"), "x").unwrap();
        match bare {
            None => fs::write(ctx.execution_path.join("a.txt"), "work\n").unwrap(),
            Some(true) => run(&built, &["init", "-q", "--bare", "of-its-own"]).await,
            Some(false) => run(&built, &["init", "-q", "of-its-own"]).await,
        }
        stays(&place, &ctx, When::Collected, why).await;
    }
}

/// Git names every ignored file, and its answer has an end: the folder of a build is named as one.
#[tokio::test]
async fn a_build_is_named_by_its_folder_after_the_delivery() {
    let place = place("wc-build").await;
    let ctx = place.member("s1", "t1").await;
    fs::create_dir(ctx.execution_path.join("built")).unwrap();
    fs::write(ctx.execution_path.join("built/x.bin"), "x").unwrap();
    let report = look_past_ignored(&place.item(&ctx.execution_path)).await;
    assert!(report.only_ignored() && report.lost[0].ends_with("：built/"), "{report:?}");
    let report = look(&place.item(&ctx.execution_path)).await;
    assert!(report.only_ignored() && report.lost[0].ends_with("：built/x.bin"), "{report:?}");
}

/// Kept for what was in it, it goes once that is gone; kept for a program in it, it does not.
#[tokio::test]
async fn a_folder_kept_for_what_is_in_it_is_looked_at_again() {
    let place = place("wc-again").await;
    let ctx = place.member("s1", "t1").await;
    fs::write(ctx.execution_path.join("new.txt"), "x").unwrap();
    stays(&place, &ctx, When::Collected, "new.txt").await;
    fs::remove_file(ctx.execution_path.join("new.txt")).unwrap();
    goes(&place, &ctx, When::Collected).await;

    let busy = place.member("s1", "t2").await;
    place.quarantine(&busy).await;
    clear(&place, &busy, When::Collected).await;
    assert!(busy.execution_path.exists());
    assert_eq!(listed(&place, &busy.execution_path).await.unwrap().kind(), Some(Kind::Shutdown.as_str()));
}

#[tokio::test]
async fn a_go_on_puts_what_its_member_touched_on_the_list() {
    let place = place("wc-untouched").await;
    let ctx = place.member("s1", "t1").await;
    fs::write(ctx.execution_path.join("new.txt"), "x").unwrap();
    place.trees.cleanup_untouched(&ctx).await;
    assert!(ctx.execution_path.join("new.txt").exists());
    assert!(listed(&place, &ctx.execution_path).await.unwrap().reason().contains("成员在里面改过东西"));
    // Git's status says nothing of this one.
    let ctx = place.member("s1", "t2").await;
    fs::write(ctx.execution_path.join("out.log"), "x").unwrap();
    place.trees.cleanup_untouched(&ctx).await;
    assert!(listed(&place, &ctx.execution_path).await.unwrap().reason().contains("out.log"));
    let ctx = place.member("s1", "t3").await;
    place.trees.cleanup_untouched(&ctx).await;
    assert!(answers::absent(&ctx.execution_path));
}

/// Nothing is removed on the word of a git that gave no answer about the branch, of which the folder says nothing.
#[tokio::test]
async fn a_branch_git_says_nothing_of_keeps_the_folder() {
    use answers::staged::{self, ENDS, asked_in, stage};
    let place = place("wc-silent").await;
    for (at, (end, ..)) in ENDS.into_iter().enumerate() {
        let ctx = place.member("s1", &format!("t{at}")).await;
        {
            let _silence = stage(staged::end(end), asked_in(&place.ws, &["rev-list"]));
            stays(&place, &ctx, When::Collected, "没能确认分支").await;
        }
        goes(&place, &ctx, When::Collected).await;
    }
}

// A try that is done again ------------------------------------------------------------------------------------------

/// The one folder that was moved aside for `ctx`.
fn moved(ctx: &Context) -> PathBuf {
    let front = format!("{}-aside-", name_of(&ctx.execution_path));
    let all = fs::read_dir(ctx.execution_path.parent().unwrap()).unwrap().map(|entry| entry.unwrap().path());
    let all: Vec<PathBuf> = all.filter(|path| name_of(path).starts_with(&front)).collect();
    assert_eq!(all.len(), 1, "{all:?}");
    all[0].clone()
}

#[tokio::test]
async fn a_try_that_is_done_again_finds_its_place_empty_and_the_old_one_is_kept() {
    let place = place("wc-rework").await;
    for (case, why) in [
        ("changed", "a.txt"),
        ("untracked", "deep/new.txt"),
        ("ignored", "out.log"),
        ("nested", "nested"),
        ("reset away", "有提交不在任何分支上"),
        ("detached", "有提交不在任何分支上"),
    ] {
        let mut ctx = place.member("s1", &format!("t-{}", case.replace(' ', "-"))).await;
        ctx.base_commit = tip(&place, "main").await;
        leave(case, &place.ws, &ctx.execution_path).await;
        let (old, was) = (ctx.branch_name.clone().unwrap(), below(&ctx.execution_path));
        let head = git(&ctx.execution_path, &["rev-parse", "HEAD"]).await.stdout;
        let status = git(&ctx.execution_path, &["status", "--porcelain", "--ignored"]).await.stdout;
        assert_eq!(place.trees.cleanup_preserving(&ctx, "run1", case).await, Preserved::Clean, "{case}");
        assert!(answers::absent(&ctx.execution_path), "{case}");

        let at = moved(&ctx);
        assert_eq!(below(&at), was, "{case}");
        let name = format!("agentoffice/{}", name_of(&at));
        assert_eq!((tip(&place, &old).await, tip(&place, &name).await), (None, ctx.base_commit.clone()), "{case}");
        // It is a work tree as before, on the branch with the new name.
        assert_eq!(git(&at, &["rev-parse", "HEAD"]).await.stdout, head, "{case}");
        assert_eq!(git(&at, &["status", "--porcelain", "--ignored"]).await.stdout, status, "{case}");
        assert_eq!(git(&at, &["symbolic-ref", "HEAD"]).await.stdout.trim(), format!("refs/heads/{name}"), "{case}");
        assert!(place.registered(&name_of(&at)).await && !place.registered(&name_of(&ctx.execution_path)).await, "{case}");

        let entry = listed(&place, &at).await.unwrap();
        assert!(entry.kind() == Some("unsaved") && entry.reason().contains(why), "{case}: {}", entry.reason());
        assert_eq!(entry.branch_name(), Some(name.as_str()));
        assert!(listed(&place, &ctx.execution_path).await.is_none(), "{case}");
        let one = leftover(&place, &at).await.expect("on the list of leftovers");
        assert!(one.state == State::Left && one.why.contains(why), "{one:?}");
        // What a look at it says is right: the branch is taken for its own.
        assert!(place.look(&at).await.unclear.is_empty(), "{case}");

        let again = place.trees.prepare(&place.db.0, &place.ws, "s1", &name_of(&ctx.execution_path), Some("main")).await.unwrap();
        assert_eq!((&again.execution_path, &again.branch_name), (&ctx.execution_path, &ctx.branch_name), "{case}");
        assert_eq!(git(&again.execution_path, &["status", "--porcelain", "--ignored"]).await.stdout, "", "{case}");
        assert_eq!(below(&at), was, "{case}");
    }
}

/// What it committed is under a ref as before, and what it had not committed is in the folder that was moved.
#[tokio::test]
async fn a_try_with_a_commit_and_more_keeps_both() {
    let place = place("wc-both").await;
    let mut ctx = place.member("s1", "t1").await;
    ctx.base_commit = tip(&place, "main").await;
    commit(&ctx.execution_path, "done.txt").await;
    fs::write(ctx.execution_path.join("draft.txt"), "草稿\r\n").unwrap();
    let was = below(&ctx.execution_path);
    let Preserved::Pinned { tip: sha, reference } = place.trees.cleanup_preserving(&ctx, "run1", "a1").await else { panic!() };
    assert_eq!(Answers::never_reused().tip(&place.ws, &reference).await.unwrap(), Some(sha.clone()));
    let at = moved(&ctx);
    assert_eq!((below(&at), tip(&place, &format!("agentoffice/{}", name_of(&at))).await), (was, Some(sha)));

    // With the commit under its ref there is nothing more in this one.
    let mut ctx = place.member("s1", "t2").await;
    ctx.base_commit = tip(&place, "main").await;
    commit(&ctx.execution_path, "done.txt").await;
    assert!(matches!(place.trees.cleanup_preserving(&ctx, "run1", "a2").await, Preserved::Pinned { .. }));
    assert!(answers::absent(&ctx.execution_path) && !place.branch("agentoffice/t2").await);
    assert_eq!(fs::read_dir(ctx.execution_path.parent().unwrap()).unwrap().count(), 1, "only that of t1");
}

/// Nothing is deleted or made where the folder cannot be moved, and the answer says so.
#[tokio::test]
async fn a_folder_that_cannot_be_moved_stays_and_the_try_is_not_done_again() {
    let place = place("wc-stuck").await;
    for stuck in ["locked", "branch", "registration"] {
        let mut ctx = place.member("s1", &format!("t-{stuck}")).await;
        ctx.base_commit = tip(&place, "main").await;
        let (dir, branch) = (ctx.execution_path.clone(), ctx.branch_name.clone().unwrap());
        fs::write(dir.join("new.txt"), "only here\r\n").unwrap();
        let own = linked(&dir).unwrap();
        let lock = place.ws.join(".git/refs/heads").join(format!("{branch}.lock"));
        match stuck {
            "locked" => run(&place.ws, &["worktree", "lock", &dir.to_string_lossy()]).await,
            "branch" => fs::write(&lock, "").unwrap(),
            _ => fs::write(own.join("gitdir"), "/elsewhere/x/.git\n").unwrap(),
        }
        let (was, refs) = (below(&dir), git(&place.ws, &["for-each-ref"]).await.stdout);
        let done = place.trees.cleanup_preserving(&ctx, "run1", stuck).await;
        let _ = fs::remove_file(&lock);
        let Preserved::KeptInPlace { why, pinned: None, left, .. } = done else { panic!("{stuck}: {done:?}") };
        assert!(why.contains("没能挪"), "{stuck}: {why}");
        assert_eq!(left, Left { folder: Still::Whole, branch: Still::Whole }, "{stuck}");
        assert_eq!((below(&dir), git(&place.ws, &["for-each-ref"]).await.stdout), (was, refs), "{stuck}");
        assert_eq!(git(&dir, &["symbolic-ref", "HEAD"]).await.stdout.trim(), format!("refs/heads/{branch}"), "{stuck}");
        let others = fs::read_dir(dir.parent().unwrap()).unwrap().filter(|e| name_of(&e.as_ref().unwrap().path()).contains("aside"));
        assert_eq!(others.count(), 0, "{stuck}");
        assert!(listed(&place, &dir).await.unwrap().reason().contains("没能重做"), "{stuck}");
    }
}

/// A rename that the system refuses: everything has its old name again.
#[tokio::test]
async fn a_folder_the_system_does_not_rename_keeps_its_branch() {
    let place = place("wc-held").await;
    let ctx = place.member("s1", "t1").await;
    let (dir, own) = (&ctx.execution_path, linked(&ctx.execution_path).unwrap());
    let branch = ctx.branch_name.as_deref().unwrap();
    let text = fs::read_to_string(own.join("gitdir")).unwrap();
    // A folder that is not empty is in the way, on every system.
    let to = dir.with_file_name("t1-aside-x");
    fs::create_dir(&to).unwrap();
    fs::write(to.join("x"), "x").unwrap();
    let why = rename_folder(&place.ws, dir, &own, &to).await.unwrap_err();
    assert!(why.contains("文件夹改不了名"), "{why}");
    assert!(dir.join("a.txt").exists() && fs::read_to_string(own.join("gitdir")).unwrap() == text);

    let sha = tip(&place, branch).await.unwrap();
    rename_branch(&place.ws, dir, &own, (branch, "agentoffice/t1-aside-x"), &sha).await.unwrap();
    assert_eq!((tip(&place, branch).await, tip(&place, "agentoffice/t1-aside-x").await), (None, Some(sha.clone())));
    rename_branch(&place.ws, dir, &own, ("agentoffice/t1-aside-x", branch), &sha).await.unwrap();
    assert_eq!((tip(&place, branch).await, tip(&place, "agentoffice/t1-aside-x").await), (Some(sha), None));
    assert_eq!(git(dir, &["status", "--porcelain"]).await.stdout, "");
}

// What comes in after the look ------------------------------------------------------------------------------------

/// The three ways on which a folder with nothing in it goes.
const WAYS: [&str; 3] = ["collected", "uncollected", "again"];

/// A member that left nothing.
async fn idle(label: &str) -> (Place, Context) {
    let place = self::place(label).await;
    let mut ctx = place.member("s1", "t1").await;
    ctx.base_commit = tip(&place, "main").await;
    (place, ctx)
}

/// The folder is there by its name with `late.txt` in it, its branch too, and it is on both lists with `why`.
async fn came_late(place: &Place, ctx: &Context, done: Option<Preserved>, why: &str) {
    let dir = &ctx.execution_path;
    assert_eq!(fs::read_to_string(dir.join("late.txt")).unwrap_or_default(), "paid for\n", "{why}");
    assert!(dir.join("a.txt").exists() && place.registered("t1").await, "{why}");
    assert_eq!(tip(place, "agentoffice/t1").await, ctx.base_commit, "{why}");
    assert_eq!(fs::read_dir(dir.parent().unwrap()).unwrap().count(), 1, "{why}");
    let entry = listed(place, dir).await.expect("on the quarantine list");
    assert!(entry.kind() == Some("unsaved") && entry.reason().contains(why), "{}", entry.reason());
    assert!(leftover(place, dir).await.expect("on the list of leftovers").why.contains(why));
    if let Some(done) = done {
        let Preserved::KeptInPlace { why: told, left, now, .. } = done else { panic!("{done:?}") };
        assert!(told.contains(why), "{told}");
        assert_eq!((left, &*now), (Left { folder: Still::Whole, branch: Still::Whole }, ctx));
    }
}

/// By ACC-WP3B. Something writes between the look and the removal, by the name of the folder.
#[tokio::test]
async fn acc_q4_what_is_written_after_the_look_is_not_lost() {
    for how in WAYS {
        let (place, ctx) = idle("wc-late").await;
        meanwhile::set_before(|dir| fs::write(dir.join("late.txt"), "paid for\n").unwrap());
        let done = clear_as(&place, &ctx, how).await;
        came_late(&place, &ctx, done, "看过以后里面又变了").await;
    }
}

/// The same, of a file that git ignores: after a delivery such files may go, but only those that were seen.
#[tokio::test]
async fn an_ignored_file_that_comes_after_the_look_stays() {
    for how in WAYS {
        let (place, ctx) = idle("wc-late-ignored").await;
        meanwhile::set_before(|dir| {
            fs::write(dir.join("out.log"), "x\n").unwrap();
            fs::write(dir.join("late.txt"), "paid for\n").unwrap();
        });
        fs::write(place.ws.join(".git/info/exclude"), "*.log\nlate.txt\n").unwrap();
        let done = clear_as(&place, &ctx, how).await;
        came_late(&place, &ctx, done, "看过以后里面又变了").await;
    }
}

/// It writes when the folder has its last name already: it gets its own back.
#[tokio::test]
async fn what_comes_in_under_the_last_name_gets_its_own_name_back() {
    for how in WAYS {
        let (place, ctx) = idle("wc-late-going").await;
        meanwhile::set(|_, going| fs::write(going.join("late.txt"), "paid for\n").unwrap());
        let done = clear_as(&place, &ctx, how).await;
        came_late(&place, &ctx, done, "看过以后里面又变了").await;
    }
}

/// The member commits after the look: the folder stays with its branch.
#[tokio::test]
async fn a_branch_that_moves_before_the_folder_goes_keeps_both() {
    for how in WAYS {
        let (place, ctx) = idle("wc-late-branch").await;
        let made = git(&place.ws, &["commit-tree", "-p", "main", "-m", "late", "main^{tree}"]).await.stdout;
        let (file, late) = (place.ws.join(".git/refs/heads/agentoffice/t1"), made.clone());
        meanwhile::set(move |_, _| fs::write(file, late).unwrap());
        let done = clear_as(&place, &ctx, how).await;
        assert_eq!(tip(&place, "agentoffice/t1").await.as_deref(), Some(made.trim()), "{how}");
        assert!(ctx.execution_path.join("a.txt").exists(), "{how}");
        let why = "看过以后它的分支 agentoffice/t1 又变了";
        assert!(listed(&place, &ctx.execution_path).await.unwrap().reason().contains(why), "{how}");
        assert!(done.is_none_or(|done| matches!(done, Preserved::KeptInPlace { why: told, .. } if told.contains(why))), "{how}");
    }
}

/// It changed, and somebody has made a folder by its name meanwhile. Whatever is said has the name that it has now.
#[tokio::test]
async fn a_folder_that_cannot_have_its_name_back_is_told_by_the_one_it_has() {
    for how in WAYS {
        let (place, ctx) = idle("wc-late-taken").await;
        let dir = ctx.execution_path.clone();
        let going = dir.with_file_name("t1.deleting");
        meanwhile::set(|dir, going| {
            fs::write(going.join("late.txt"), "paid for\n").unwrap();
            fs::create_dir(dir).unwrap();
            fs::write(dir.join("other.txt"), "new\n").unwrap();
        });
        let done = clear_as(&place, &ctx, how).await;
        assert_eq!(fs::read_to_string(going.join("late.txt")).unwrap(), "paid for\n", "{how}");
        assert_eq!(fs::read_to_string(dir.join("other.txt")).unwrap(), "new\n", "{how}");
        assert_eq!(tip(&place, "agentoffice/t1").await, ctx.base_commit, "{how}");
        let why = listed(&place, &dir).await.unwrap().reason().to_string();
        assert!(why.contains("它现在叫 t1.deleting，没能改回原名"), "{how}: {why}");
        let Some(done) = done else { continue };
        let Preserved::KeptInPlace { left, now, .. } = done else { panic!("{done:?}") };
        assert_eq!((&now.execution_path, left.folder), (&going, Still::Whole));
    }
}

/// What an earlier deletion left is in the way: nothing is renamed over it.
#[tokio::test]
async fn a_folder_beside_what_a_deletion_left_stays() {
    for how in WAYS {
        let (place, ctx) = idle("wc-late-beside").await;
        let other = ctx.execution_path.with_file_name("t1.deleting");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("x"), "x").unwrap();
        let done = clear_as(&place, &ctx, how).await;
        assert!(ctx.execution_path.join("a.txt").exists() && other.join("x").exists(), "{how}");
        assert!(listed(&place, &ctx.execution_path).await.unwrap().reason().contains("旁边还有一份没删完的"), "{how}");
        assert!(done.is_none_or(|done| matches!(done, Preserved::KeptInPlace { .. })), "{how}");
    }
}

/// The folder went, its branch did not. Nothing that is said has the folder still there, whatever is in its place now.
async fn says_it_is_gone(place: &Place, ctx: &Context, done: Option<Preserved>) {
    let reason = reason_of(place, &ctx.execution_path).await.unwrap();
    let Some(done) = done else {
        assert!(reason.starts_with("成员的工作目录收掉了，但是") && !reason.contains("没有收掉"), "{reason}");
        return;
    };
    let Preserved::KeptInPlace { why, left, .. } = done else { panic!("{done:?}") };
    assert!(why.starts_with("成员的工作目录收掉了，但是") && reason == format!("没能重做：{why}"), "{why}, {reason}");
    assert_eq!(left, Left { folder: Still::Gone, branch: Still::Whole });
}

/// It is gone, and by then somebody writes by its old name: that is not touched, and it is no room for the next try.
#[tokio::test]
async fn what_is_written_at_the_old_place_at_the_last_moment_stays() {
    for how in WAYS {
        let (place, ctx) = idle("wc-late-again").await;
        meanwhile::set_last(|dir, _| {
            fs::create_dir(dir).unwrap();
            fs::write(dir.join("late.txt"), "paid for\n").unwrap();
        });
        let done = clear_as(&place, &ctx, how).await;
        assert_eq!(fs::read_to_string(ctx.execution_path.join("late.txt")).unwrap(), "paid for\n", "{how}");
        assert!(listed(&place, &ctx.execution_path).await.unwrap().reason().contains("原来的位置上又有了别的东西"), "{how}");
        says_it_is_gone(&place, &ctx, done).await;
    }
}

/// The folder is gone, and its branch has a commit that nothing else has: the lists lead to that.
#[tokio::test]
async fn a_branch_without_its_folder_is_on_the_lists() {
    for how in ["collected", "uncollected"] {
        let (place, ctx) = idle("wc-branch-only").await;
        commit(&ctx.execution_path, "work.txt").await;
        let sha = tip(&place, "agentoffice/t1").await;
        fs::remove_dir_all(&ctx.execution_path).unwrap();
        clear_as(&place, &ctx, how).await;
        assert_eq!(tip(&place, "agentoffice/t1").await, sha, "{how}");
        let entry = listed(&place, &ctx.execution_path).await.expect("on the quarantine list");
        assert_eq!(entry.branch_name(), Some("agentoffice/t1"), "{how}");
        assert!(entry.reason().starts_with("成员的工作目录已经不在了，它的分支没有动：有提交"), "{}", entry.reason());
        let one = leftover(&place, &ctx.execution_path).await.expect("on the list of leftovers");
        assert!(one.state == State::Gone && one.why.contains("有提交只在成员自己的分支 agentoffice/t1 上"), "{one:?}");
    }
}

/// The branch of the member gets another commit right before it is deleted. It stays, and is on both lists.
#[tokio::test]
async fn a_commit_that_comes_to_the_branch_after_the_look_is_not_lost() {
    for how in WAYS {
        let (place, ctx) = idle("wc-late-tip").await;
        let made = git(&place.ws, &["commit-tree", "-p", "main", "-m", "late", "main^{tree}"]).await.stdout.trim().to_string();
        let (ws, late) = (place.ws.to_path_buf(), made.clone());
        {
            let _before = started::before_each(move |cwd, args| {
                if cwd == ws && args.starts_with(&["worktree", "list"]) {
                    fs::write(cwd.join(".git/refs/heads/agentoffice/t1"), format!("{late}\n")).unwrap();
                }
            });
            let done = clear_as(&place, &ctx, how).await;
            says_it_is_gone(&place, &ctx, done).await;
        }
        assert_eq!(tip(&place, "agentoffice/t1").await, Some(made), "{how}");
        let entry = listed(&place, &ctx.execution_path).await.unwrap_or_else(|| panic!("{how}: not listed"));
        assert_eq!(entry.branch_name(), Some("agentoffice/t1"), "{how}");
    }
}

/// `None`: after a delivery or before one; else what came of making room for the next try.
async fn clear_as(place: &Place, ctx: &Context, how: &str) -> Option<Preserved> {
    match how {
        "collected" => place.trees.cleanup_collected(ctx).await,
        "uncollected" => place.trees.cleanup_uncollected(ctx).await,
        _ => return Some(place.trees.cleanup_preserving(ctx, "r", "a").await),
    }
    None
}

/// Why `dir` is on the quarantine list.
async fn reason_of(place: &Place, dir: &Path) -> Option<String> {
    listed(place, dir).await.map(|one| one.reason().to_string())
}

// By ACC-WP3B -----------------------------------------------------------------------------------------------------

#[cfg(windows)]
fn held(path: &Path) -> fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    fs::OpenOptions::new().read(true).share_mode(1).open(path).unwrap()
}

/// A real program has a file of it open when its folder is to be moved, after it was looked whether somebody is in it.
#[cfg(windows)]
#[tokio::test]
async fn acc_q3_a_folder_in_use_gets_its_branch_back() {
    for back in [true, false] {
        let place = self::place("acc-held").await;
        let mut ctx = place.member("s1", "t1").await;
        ctx.base_commit = tip(&place, "main").await;
        let dir = ctx.execution_path.clone();
        fs::write(dir.join("new.txt"), "only here\r\n").unwrap();
        let was = contents(&dir);
        let (ws, file) = (place.ws.to_path_buf(), dir.join("new.txt"));
        let open = Arc::new(StdMutex::new(Vec::new()));
        let inner = open.clone();
        let done = {
            let _before = started::before_each(move |cwd, args| {
                if cwd != ws || !args.starts_with(&["update-ref"]) {
                    return;
                }
                let mut open = inner.lock().unwrap();
                if open.is_empty() {
                    open.push(held(&file));
                }
                // The second one that is made is the old name again.
                if !back && !args.contains(&"-d") && args[2] == "refs/heads/agentoffice/t1" {
                    fs::write(cwd.join(".git/refs/heads/agentoffice/t1.lock"), "").unwrap();
                }
            });
            place.trees.cleanup_preserving(&ctx, "r", "a").await
        };
        open.lock().unwrap().clear();
        let _ = fs::remove_file(place.ws.join(".git/refs/heads/agentoffice/t1.lock"));
        let Preserved::KeptInPlace { why, now, .. } = &done else { panic!("{done:?}") };
        assert_eq!(contents(&dir), was);
        assert_eq!(fs::read_dir(dir.parent().unwrap()).unwrap().count(), 1);
        assert_eq!(tip(&place, "agentoffice/t1").await.is_some(), back);
        // Its branch has the name that is told and that is on the list.
        let branch = now.branch_name.as_deref().unwrap();
        assert_eq!(tip(&place, branch).await, ctx.base_commit);
        assert_eq!(listed(&place, &dir).await.unwrap().branch_name(), Some(branch));
        assert!(back == (branch == "agentoffice/t1") && (back || why.contains(branch)), "{why}");
        assert_eq!(git(&dir, &["symbolic-ref", "HEAD"]).await.stdout.trim(), format!("refs/heads/{branch}"));
    }
}

/// A program has a file of it open from after the look on: it is not deleted under it.
#[cfg(windows)]
#[tokio::test]
async fn a_folder_with_an_open_file_is_not_deleted() {
    use std::{cell::RefCell, rc::Rc};
    for how in WAYS {
        let (place, ctx) = idle("wc-late-open").await;
        let open = Rc::new(RefCell::new(None));
        let into = open.clone();
        meanwhile::set_before(move |dir| {
            fs::write(dir.join("late.txt"), "paid for\n").unwrap();
            *into.borrow_mut() = Some(held(&dir.join("late.txt")));
        });
        let done = clear_as(&place, &ctx, how).await;
        drop(open.borrow_mut().take());
        came_late(&place, &ctx, done, "有程序正开着它里面的文件，或者没有权限").await;
    }
}

/// The registration cannot be written: the folder gets its name back.
#[tokio::test]
async fn acc_q3_a_registration_that_cannot_be_written_puts_all_back() {
    let place = self::place("acc-ro").await;
    let mut ctx = place.member("s1", "t1").await;
    ctx.base_commit = tip(&place, "main").await;
    let dir = ctx.execution_path.clone();
    fs::write(dir.join("new.txt"), "only here\r\n").unwrap();
    let file = linked(&dir).unwrap().join("gitdir");
    let (was, text) = (contents(&dir), fs::read(&file).unwrap());
    let normal = fs::metadata(&file).unwrap().permissions();
    let mut shut = normal.clone();
    shut.set_readonly(true);
    fs::set_permissions(&file, shut).unwrap();
    let done = place.trees.cleanup_preserving(&ctx, "r", "a").await;
    fs::set_permissions(&file, normal).unwrap();
    assert!(matches!(done, Preserved::KeptInPlace { left: Left { folder: Still::Whole, branch: Still::Whole }, .. }), "{done:?}");
    assert_eq!((contents(&dir), fs::read(&file).unwrap()), (was, text));
    assert_eq!(git(&dir, &["status", "--porcelain"]).await.stdout, "?? new.txt\n");
}

/// The two places in `prepare`: the setup commands have no yes, or whether they have one cannot be read.
#[tokio::test]
async fn acc_q5_a_folder_without_a_yes_to_its_setup_keeps_what_came_in() {
    for broken in [false, true] {
        let place = self::place("acc-setup").await;
        fs::write(place.ws.join(".agentoffice.json"), r#"{"worktree":{"setupCommands":["npm run x"]}}"#).unwrap();
        if broken {
            place.db.0.close();
        }
        let (ws, dir) = (place.ws.to_path_buf(), place.trees.base().join("s1/t1"));
        let (into, once) = (dir.clone(), StdMutex::new(false));
        let done = {
            let _hook = started::before_each(move |cwd, _| {
                if cwd == ws && into.is_dir() && !std::mem::replace(&mut *once.lock().unwrap(), true) {
                    fs::write(into.join("hook.txt"), "only here\n").unwrap();
                }
            });
            place.trees.prepare(&place.db.0, &place.ws, "s1", "t1", None).await
        };
        assert!(done.is_err());
        assert!(dir.join("hook.txt").exists(), "broken: {broken}");
        assert!(reason_of(&place, &dir).await.unwrap().contains("hook.txt"));
    }
}

/// Beside ignored files: what cannot be told, and what would be lost of another kind. Each alone keeps the folder.
#[tokio::test]
async fn acc_gap_ignored_files_are_all_there_is_or_it_stays() {
    let place = self::place("acc-only").await;
    for (at, case) in ["locked", "skipped", "committed", "half done"].into_iter().enumerate() {
        let ctx = place.member("s1", &format!("t{at}")).await;
        leave(case, &place.ws, &ctx.execution_path).await;
        fs::write(ctx.execution_path.join("out.log"), "x\n").unwrap();
        place.trees.cleanup_collected(&ctx).await;
        assert!(ctx.execution_path.join("out.log").exists(), "{case}");
        assert!(reason_of(&place, &ctx.execution_path).await.is_some(), "{case}");
    }
}

/// A folder of the same name elsewhere, as when the data folder was copied, has the registration: it is not taken over.
#[tokio::test]
async fn acc_gap_the_registration_of_a_namesake_is_left_alone() {
    let place = self::place("acc-namesake").await;
    let mut ctx = place.member("s1", "t1").await;
    ctx.base_commit = tip(&place, "main").await;
    fs::write(ctx.execution_path.join("new.txt"), "x").unwrap();
    let file = linked(&ctx.execution_path).unwrap().join("gitdir");
    let text = "/elsewhere/t1/.git\n";
    fs::write(&file, text).unwrap();
    // No git in the folder before that: it would write its own place there again.
    let done = place.trees.put_away(&ctx, None).await;
    assert!(done.is_err() && ctx.execution_path.join("new.txt").exists());
    assert_eq!(fs::read_to_string(&file).unwrap(), text);
}

/// With a commit of the member's the way to `put_away` is another: a program in the folder keeps it there as well.
#[tokio::test]
async fn acc_gap_a_quarantined_folder_with_a_commit_is_not_moved_or_cleared() {
    let place = self::place("acc-busy").await;
    let mut ctx = place.member("s1", "t1").await;
    ctx.base_commit = tip(&place, "main").await;
    commit(&ctx.execution_path, "w.txt").await;
    place.quarantine(&ctx).await;
    let done = place.trees.cleanup_preserving(&ctx, "r", "a").await;
    assert!(matches!(&done, Preserved::KeptInPlace { why, pinned: Some(_), .. } if why.contains("处于隔离状态")), "{done:?}");
    assert!(ctx.execution_path.join("w.txt").exists() && tip(&place, "agentoffice/t1").await.is_some());
    assert_eq!(reason_of(&place, &ctx.execution_path).await.unwrap(), "关机时退出仍未确认");
}

// Before one of the commands --------------------------------------------------------------------------------------

/// Clears with `act` right before the git command number `at` of this place. Also what the commands were.
async fn clear_with(
    (place, ctx): (&Place, &Context),
    how: &str,
    at: usize,
    act: impl Fn() + Send + Sync + 'static,
) -> (Option<Preserved>, Vec<String>) {
    let (ws, data) = (place.ws.to_path_buf(), place.trees.base().to_path_buf());
    let log = std::sync::Arc::new(StdMutex::new(Vec::new()));
    let into = log.clone();
    let done = {
        let _before = started::before_each(move |cwd, args| {
            if !cwd.starts_with(&ws) && !cwd.starts_with(&data) {
                return;
            }
            let mut log = into.lock().unwrap();
            log.push(args.join(" "));
            if log.len() - 1 == at {
                act();
            }
        });
        clear_as(place, ctx, how).await
    };
    let log = log.lock().unwrap().clone();
    (done, log)
}

/// The numbers of the commands that `how` runs, when nobody comes in: those of the look at the folder, and all.
async fn commands(how: &str) -> (Vec<usize>, Vec<String>) {
    let (place, ctx) = idle("wc-commands").await;
    let (_, log) = clear_with((&place, &ctx), how, usize::MAX, || {}).await;
    let look = (0..log.len()).filter(|at| log[*at].starts_with("--no-optional-locks")).collect();
    (look, log)
}

/// By ACC-WP3B. A file comes in by the name of the folder while it is looked at: before the first question to git, before
/// it is asked for new files, and twice after that, when it has nothing more to say of them. What the folder is held
/// against in the end must be from the beginning of this look, not from later. It is the first `status` that counts: who
/// looks again right before the deletion asks once more. How many commands follow it is up to the settings of git: with
/// `core.autocrlf` the files are not byte for byte those of the commit, which takes one more.
async fn a_file_during_the_look(how: &str) {
    let (look, log) = commands(how).await;
    let after =
        |at: usize, word: &str| (at..log.len()).find(|at| log[*at].contains(word)).unwrap_or_else(|| panic!("{how}: no {word}: {log:#?}"));
    // The look ends with what it asks of the files. Whatever comes next asks first where the repository is.
    let asked = after(0, " status --porcelain");
    let last = after(asked, " rev-parse ") - 1;
    assert!(look[0] < asked && asked + 1 < last && log[last].contains(" hash-object "), "{how}: {log:#?}");
    for at in [look[0], asked, asked + 1, last] {
        let (place, ctx) = idle("wc-any-file").await;
        let (dir, wrote) = (ctx.execution_path.clone(), std::sync::Arc::new(StdMutex::new(false)));
        let (into, flag) = (dir.clone(), wrote.clone());
        let act = move || *flag.lock().unwrap() = into.is_dir() && fs::write(into.join("late.txt"), "paid for\n").is_ok();
        let (done, log) = clear_with((&place, &ctx), how, at, act).await;
        let command = &log[at];
        assert!(*wrote.lock().unwrap(), "{how} {at} {command}");
        let all = fs::read_dir(dir.parent().unwrap()).unwrap().map(|one| one.unwrap().path());
        let has: Vec<PathBuf> = all.filter(|one| one.join("late.txt").exists()).collect();
        assert_eq!(has.len(), 1, "{how} {at} {command}: {has:?} {done:?}");
        assert_eq!(fs::read_to_string(has[0].join("late.txt")).unwrap(), "paid for\n");
        let entry = listed(&place, &has[0]).await;
        let entry = entry.unwrap_or_else(|| panic!("{how} {at} {command}: not on the quarantine list, {done:?}"));
        // Its branch is there under the name that the list has.
        assert!(tip(&place, entry.branch_name().unwrap()).await.is_some(), "{how} {at} {command}");
        if let Some(Preserved::KeptInPlace { now, left, .. }) = &done {
            assert_eq!((&now.execution_path, left.folder), (&has[0], Still::Whole), "{how} {at} {command}");
        }
    }
}

/// By ACC-WP3B. The branch gets another commit before the first and the last question of the look, before the branch
/// is asked for once more, and before it is deleted.
async fn a_commit_before_the_branch_goes(how: &str) {
    let (look, log) = commands(how).await;
    let again = log.iter().rposition(|one| one.starts_with("for-each-ref")).unwrap();
    let goes = log.iter().rposition(|one| one.starts_with("update-ref -d")).unwrap();
    assert!(look.last().unwrap() < &again && again < goes, "{how}: {log:#?}");
    for at in [look[0], *look.last().unwrap(), again, goes] {
        let (place, ctx) = idle("wc-any-tip").await;
        let made = git(&place.ws, &["commit-tree", "-p", "main", "-m", "late", "main^{tree}"]).await.stdout.trim().to_string();
        let (file, late) = (place.ws.join(".git/refs/heads/agentoffice/t1"), made.clone());
        let (done, log) = clear_with((&place, &ctx), how, at, move || fs::write(&file, format!("{late}\n")).unwrap()).await;
        let command = &log[at];
        let kept = git(&place.ws, &["for-each-ref", "--contains", &made, "--format=%(refname)"]).await.stdout;
        assert!(!kept.trim().is_empty(), "{how} {at} {command}: lost, {done:?}");
        // A ref that is made to keep it is told of by itself.
        if matches!(&done, Some(Preserved::Pinned { tip, .. }) if *tip == made) {
            continue;
        }
        let list = place.trees.quarantine_list().list().await;
        let on_it = |one: &Entry| one.branch_name().is_some_and(|name| kept.lines().any(|kept| kept == format!("refs/heads/{name}")));
        assert!(list.iter().any(on_it), "{how} {at} {command}: not on the quarantine list, {kept} {list:?} {done:?}");
    }
}

#[tokio::test]
async fn a_file_during_the_look_is_not_lost_after_a_delivery() {
    a_file_during_the_look("collected").await;
}

#[tokio::test]
async fn a_file_during_the_look_is_not_lost_without_a_delivery() {
    a_file_during_the_look("uncollected").await;
}

#[tokio::test]
async fn a_file_during_the_look_is_not_lost_before_the_next_try() {
    a_file_during_the_look("again").await;
}

#[tokio::test]
async fn a_commit_before_the_branch_goes_is_not_lost_after_a_delivery() {
    a_commit_before_the_branch_goes("collected").await;
}

#[tokio::test]
async fn a_commit_before_the_branch_goes_is_not_lost_without_a_delivery() {
    a_commit_before_the_branch_goes("uncollected").await;
}

#[tokio::test]
async fn a_commit_before_the_branch_goes_is_not_lost_before_the_next_try() {
    a_commit_before_the_branch_goes("again").await;
}

/// A deletion without the user's yes goes by what a look saw. Anybody in `worktree` could say that they looked, so there
/// is one place that does, and it has to be [`Worktrees::remove_as_seen`]. Outside of `worktree` the compiler sees to it.
#[test]
fn only_the_clean_up_deletes_without_a_yes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let (mut open, mut files) = (vec![root.clone()], vec![]);
    while let Some(dir) = open.pop() {
        for path in fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path()) {
            match path.is_dir() {
                true => open.push(path),
                false => files.push(path),
            }
        }
    }
    let mut found = vec![];
    for file in files.iter().filter(|file| file.extension().is_some_and(|e| e == "rs")) {
        let name = file.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
        if name == "worktree_clearing_tests.rs" {
            continue;
        }
        // Elsewhere `Nothing` is a word of others.
        let words: &[&str] = if name.starts_with("worktree") { &["take_away", "Nothing", "Look("] } else { &["take_away"] };
        let source = fs::read_to_string(file).unwrap();
        let code = source.lines().map(str::trim).filter(|line| !line.starts_with("//"));
        found.extend(code.filter(|line| words.iter().any(|word| line.contains(word))).map(|line| format!("{name}: {line}")));
    }
    found.sort();
    let known = [
        "worktree_clearing.rs: let gone = take_away(&item(context), &Nothing { seen: &seen.all, workspace, branch }).await;",
        "worktree_clearing.rs: use super::removing::{Nothing, take_away};",
        "worktree_removing.rs: Look(&'a Nothing<'a>),",
        "worktree_removing.rs: Word::Look(nothing) => nothing,",
        "worktree_removing.rs: Word::Look(nothing) => nothing.seen,",
        "worktree_removing.rs: delete_one(item, Word::Look(nothing), false).await.map_err(|failed| match failed {",
        "worktree_removing.rs: pub(super) async fn take_away(item: &Item, nothing: &Nothing<'_>) -> Result<Rest, Stuck> {",
        "worktree_removing.rs: pub(super) struct Nothing<'a> {",
    ];
    assert_eq!(found, known, "a folder is deleted without the user's yes only where it was looked at first");
}
