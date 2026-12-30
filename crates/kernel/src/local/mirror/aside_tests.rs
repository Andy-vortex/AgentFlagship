use std::fs;
use std::path::PathBuf;

use super::super::tests::{Fake, git_text, import_plain, put, setup, sync_plain, tracked};
use super::super::{Area, MirrorError, out};
use super::*;
use crate::local::scan::{Native, ScanOptions};

/// Everything that was put aside, by its place in the copy.
fn aside(area: &Area) -> Vec<(String, Vec<u8>)> {
    let Ok(all) = fs::read_dir(area.base().join(SET_ASIDE)) else { return Vec::new() };
    let mut out = Vec::new();
    for dir in all.map(|one| one.unwrap().path()) {
        let inside = strays::all(&dir, None, |_| true);
        assert!(inside.unsure.is_empty());
        out.extend(inside.files.iter().map(|one| (one.name.clone(), fs::read(dir.join(&one.name)).unwrap())));
    }
    out.sort();
    out
}

fn owned(all: &[(&str, &str)]) -> Vec<(String, Vec<u8>)> {
    all.iter().map(|(name, text)| (name.to_string(), text.as_bytes().to_vec())).collect()
}

async fn imported(label: &str) -> (util::TestDir, util::TestDir, Area, PathBuf) {
    let (user, data, area) = setup(label);
    put(&user, "a.txt", b"a");
    put(&user, "sub/b.txt", b"b");
    import_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    let mirror = area.mirror();
    (user, data, area, mirror)
}

// D1
#[tokio::test]
async fn what_only_the_copy_has_is_put_aside_and_told() {
    let (user, _data, area, mirror) = imported("aside-kept").await;
    put(&mirror, "草稿.txt", "只在这里".as_bytes());
    put(&mirror, "a.txt", "改过".as_bytes());
    put(&mirror, "新的/深/c.txt", b"c");
    git_text(&mirror, &["config", "core.quotepath", "true"]);
    assert_eq!(news(area.base()), None);
    let outcome = sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    assert!(outcome.repaired);
    assert_eq!(tracked(&mirror), ["a.txt", "sub/b.txt"]);
    assert_eq!(fs::read(mirror.join("a.txt")).unwrap(), b"a");
    assert!(!mirror.join("草稿.txt").exists() && !mirror.join("新的").exists());
    assert_eq!(aside(&area), owned(&[("a.txt", "改过"), ("新的/深/c.txt", "c"), ("草稿.txt", "只在这里")]));
    let said = news(area.base()).unwrap();
    let place = list(area.base())[0]["path"].as_str().unwrap().to_string();
    assert!(said.contains("3 个") && said.contains("草稿.txt") && said.contains(&place), "{said}");
    assert_eq!(news(area.base()), None, "told twice");
    assert_eq!(list(area.base())[0]["files"], 3);
    // Clean again: nothing more is moved, and what was is still there.
    put(&user, "a.txt", b"a2");
    assert!(!sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap().repaired);
    assert_eq!((aside(&area).len(), news(area.base())), (3, None));
}

// D1: a file a rule names is somebody's file too. Before, it got into `main` with the next commit, or was lost.
#[tokio::test]
async fn an_ignored_file_counts_like_any_other() {
    let (user, _data, area, mirror) = imported("aside-ignored").await;
    put(&user, ".gitignore", b"*.log\nbuild/\n");
    sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    put(&mirror, "笔记.log", b"x");
    put(&mirror, "build/out.txt", b"y");
    put(&user, "a.txt", b"a2");
    sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    assert_eq!(tracked(&mirror), [".gitignore", "a.txt", "sub/b.txt"]);
    assert_eq!(aside(&area), owned(&[("build/out.txt", "y"), ("笔记.log", "x")]));
}

// D1: git does not record what is in a repository inside, so it moves as one.
#[tokio::test]
async fn a_repository_inside_moves_as_one() {
    let (_user, _data, area, mirror) = imported("aside-nested").await;
    put(&mirror, "里面的/x.txt", b"x");
    git_text(&mirror.join("里面的"), &["init", "--quiet"]);
    sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    assert!(!mirror.join("里面的").exists());
    let names: Vec<String> = aside(&area).into_iter().map(|(name, _)| name).collect();
    assert!(names.contains(&"里面的/x.txt".into()) && names.contains(&"里面的/.git/HEAD".into()), "{names:?}");
}

// D1: a sync that was killed leaves what it copied. The user's folder has it, so nothing is put aside.
#[tokio::test]
async fn what_the_users_folder_has_is_not_put_aside() {
    let (user, _data, area, mirror) = imported("aside-theirs").await;
    put(&user, "a.txt", b"new");
    put(&user, "c.txt", b"c");
    put(&mirror, "a.txt", b"new");
    put(&mirror, "c.txt", b"c");
    fs::remove_file(mirror.join("sub/b.txt")).unwrap();
    assert!(sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap().repaired);
    assert_eq!(tracked(&mirror), ["a.txt", "c.txt", "sub/b.txt"]);
    assert_eq!((aside(&area), news(area.base())), (Vec::new(), None));
}

// D1: as long as the user's file is not as good: what counts is the content.
#[tokio::test]
async fn a_file_as_long_as_the_users_is_put_aside_when_it_differs() {
    let (user, _data, area, mirror) = imported("aside-as-long").await;
    put(&user, "a.txt", b"mine");
    put(&user, "c.txt", b"mine");
    put(&mirror, "a.txt", b"ours");
    put(&mirror, "c.txt", b"ours");
    assert!(sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap().repaired);
    assert_eq!(aside(&area), owned(&[("a.txt", "ours"), ("c.txt", "ours")]));
    assert_eq!((fs::read(mirror.join("a.txt")).unwrap(), fs::read(mirror.join("c.txt")).unwrap()), (b"mine".to_vec(), b"mine".to_vec()));
}

// D1: some of it was moved when it had to stop: the user is told where that is, and the next sync takes the rest.
#[tokio::test]
async fn what_was_moved_before_a_stop_is_told() {
    let (_user, _data, area, mirror) = imported("aside-part").await;
    put(&mirror, "1.txt", b"first");
    put(&mirror, "z/2.txt", b"second");
    #[cfg(windows)]
    let held = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new().read(true).share_mode(0).open(mirror.join("z/2.txt")).unwrap()
    };
    #[cfg(unix)]
    let mode = |mode| fs::set_permissions(mirror.join("z"), std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
    #[cfg(unix)]
    {
        mode(0o500);
        if fs::write(mirror.join("z/probe"), "x").is_ok() {
            return; // Root may write anywhere.
        }
    }
    let stopped = sync_plain(&area, &ScanOptions::v1(), &Native).await;
    #[cfg(windows)]
    drop(held);
    #[cfg(unix)]
    mode(0o700);
    let Err(MirrorError::OnlyHere(why)) = stopped else { panic!("{stopped:?}") };
    let place = list(area.base())[0]["path"].as_str().unwrap().to_string();
    assert!(why.contains("z/2.txt") && !why.contains("1.txt") && why.contains(&place), "{why}");
    let said = news(area.base()).expect("nobody was told of what was moved");
    assert!(said.contains("1.txt") && !said.contains("2.txt") && said.contains(&place), "{said}");
    assert_eq!(fs::read(mirror.join("z/2.txt")).unwrap(), b"second");
    sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    assert_eq!(aside(&area), owned(&[("1.txt", "first"), ("z/2.txt", "second")]));
}

// D1: what cannot be looked at in a folder may be only there, so the folder is put aside as a whole. Windows has no such
// folder that a test may make without a change of rights that outlives it.
#[cfg(unix)]
#[tokio::test]
async fn a_folder_that_cannot_be_looked_through_is_put_aside() {
    use std::os::unix::fs::PermissionsExt;
    let (user, _data, area, mirror) = imported("aside-closed").await;
    for root in [&*user, &*mirror] {
        put(root, "node_modules/known.js", b"same");
    }
    let closed = mirror.join("node_modules/closed");
    put(&mirror, "node_modules/closed/only.js", b"only here");
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(&closed).is_ok() {
        return; // Root may look anywhere.
    }
    let cleared = clear_the_way(&area, &mirror, "HEAD", &Native, Known::Nothing).await;
    let when = fs::read_dir(area.base().join(SET_ASIDE)).ok().and_then(|mut all| all.next()).map(|one| one.unwrap().path());
    let now = when.as_ref().map_or(closed.clone(), |when| when.join("node_modules/closed"));
    fs::set_permissions(&now, fs::Permissions::from_mode(0o700)).unwrap();
    cleared.unwrap();
    assert!(when.is_some() && !mirror.join("node_modules").exists(), "it is left for git to clear");
    assert_eq!(fs::read(now.join("only.js")).unwrap(), b"only here");
}

#[cfg(windows)]
fn link_dir(link: &Path, target: &Path) {
    use std::os::windows::process::CommandExt;
    let mut mklink = std::process::Command::new("cmd");
    mklink.args(["/c", "mklink", "/J"]).arg(link).arg(target).stdin(std::process::Stdio::null());
    let out = mklink.creation_flags(0x0800_0000).output().unwrap(); // CREATE_NO_WINDOW
    assert!(out.status.success(), "mklink /J failed: {}", String::from_utf8_lossy(&out.stderr));
}

#[cfg(not(windows))]
fn link_dir(link: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

// D1: a folder of the copy became a link: the link is put aside, and what is behind it is not the copy's.
#[tokio::test]
async fn a_link_in_place_of_a_folder_is_put_aside_alone() {
    let (user, _data, area, mirror) = imported("aside-link").await;
    let other = util::test_dir("aside-link-other");
    put(&other, "b.txt", b"somebody else's");
    put(&other, "deep/c.txt", b"theirs");
    fs::remove_dir_all(mirror.join("sub")).unwrap();
    link_dir(&mirror.join("sub"), &other);
    clear_the_way(&area, &mirror, "HEAD", &Native, Known::Nothing).await.unwrap();
    assert!(fs::symlink_metadata(mirror.join("sub")).is_err(), "the link is still in the way");
    let when = fs::read_dir(area.base().join(SET_ASIDE)).unwrap().next().unwrap().unwrap().path();
    assert!(is_link(&when.join("sub")).unwrap());
    assert!(!sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap().committed);
    assert_eq!(fs::read(mirror.join("sub/b.txt")).unwrap(), b"b");
    assert_eq!(fs::read(other.join("b.txt")).unwrap(), b"somebody else's");
    assert_eq!(fs::read(other.join("deep/c.txt")).unwrap(), b"theirs");
    assert_eq!(fs::read(user.join("sub/b.txt")).unwrap(), b"b");
}

// D1: nobody can tell what is there: nothing is cleared.
#[tokio::test]
async fn without_an_answer_of_git_nothing_is_cleared() {
    let (_user, _data, area, mirror) = imported("aside-no-answer").await;
    put(&mirror, "草稿.txt", b"x");
    let index = mirror.join(".git/index");
    let whole = fs::read(&index).unwrap();
    fs::write(&index, b"DIRC").unwrap();
    assert!(matches!(sync_plain(&area, &ScanOptions::v1(), &Native).await, Err(MirrorError::Git(_))));
    assert!(matches!(out::mark_back(&area).await, Err(MirrorError::Git(_))));
    assert_eq!(fs::read(mirror.join("草稿.txt")).unwrap(), b"x");
    fs::write(&index, whole).unwrap();
    sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    assert_eq!(aside(&area), owned(&[("草稿.txt", "x")]));
}

// D1: it cannot be put aside: the copy stays as it is, and the sync does not go on.
#[tokio::test]
async fn what_cannot_be_put_aside_stops_the_sync() {
    let (user, _data, area, mirror) = imported("aside-stuck").await;
    put(&mirror, "草稿.txt", b"x");
    put(&mirror, "a.txt", b"changed");
    put(&user, "sub/b.txt", b"b2");
    // A file where the folder would be.
    let block = area.base().join(SET_ASIDE);
    fs::write(&block, b"").unwrap();
    let head = git_text(&mirror, &["rev-parse", "HEAD"]);
    let error = sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap_err();
    let MirrorError::OnlyHere(said) = &error else { panic!("{error}") };
    assert!(said.contains("草稿.txt") && said.contains("没有清掉它"), "{said}");
    assert_eq!((fs::read(mirror.join("草稿.txt")).unwrap(), fs::read(mirror.join("a.txt")).unwrap()), (b"x".to_vec(), b"changed".to_vec()));
    assert_eq!((git_text(&mirror, &["rev-parse", "HEAD"]), news(area.base())), (head, None));
    fs::remove_file(&block).unwrap();
    sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    assert_eq!(aside(&area), owned(&[("a.txt", "changed"), ("草稿.txt", "x")]));
}

// D1: a sync that fails takes back what it put there itself, and only that.
#[tokio::test]
async fn a_sync_that_fails_clears_its_own_files_only() {
    let (user, _data, area, mirror) = imported("aside-rollback").await;
    put(&user, "c.txt", b"c");
    put(&user, "d.txt", b"d");
    let meanwhile = mirror.join("成员写的.txt");
    let changed = mirror.join("c.txt");
    // After the first new file is there somebody writes next to it and into it, and the disk is full.
    let fake = Fake {
        after: Some(Box::new(move |rel, _| {
            if rel != "d.txt" {
                return Ok(());
            }
            fs::write(&meanwhile, "只在这里")?;
            fs::write(&changed, "接着写的")?;
            Err(io::Error::from(io::ErrorKind::StorageFull))
        })),
        ..Fake::default()
    };
    let result = sync_plain(&area, &ScanOptions::v1(), &fake).await;
    assert!(matches!(result, Err(MirrorError::DiskFull)), "{result:?}");
    assert_eq!((names_in(&mirror), tracked(&mirror)), (vec!["a.txt".into(), "sub".into()], vec!["a.txt".into(), "sub/b.txt".into()]));
    assert_eq!(aside(&area), owned(&[("c.txt", "接着写的"), ("成员写的.txt", "只在这里")]));
    // Without anybody else nothing is put aside, also when the user's folder has gone on.
    let (user, _data, area, mirror) = imported("aside-rollback-own").await;
    put(&user, "c.txt", b"c");
    put(&user, "d.txt", b"d");
    let theirs = user.join("c.txt");
    let fake = Fake {
        after: Some(Box::new(move |rel, _| {
            if rel != "d.txt" {
                return Ok(());
            }
            fs::write(&theirs, "用户接着写")?;
            Err(io::Error::from(io::ErrorKind::StorageFull))
        })),
        ..Fake::default()
    };
    assert!(sync_plain(&area, &ScanOptions::v1(), &fake).await.is_err());
    assert_eq!((names_in(&mirror), aside(&area)), (vec!["a.txt".into(), "sub".into()], Vec::new()));
}

fn names_in(mirror: &std::path::Path) -> Vec<String> {
    let all = fs::read_dir(mirror).unwrap().map(|one| one.unwrap().file_name().to_string_lossy().into_owned());
    let mut all: Vec<String> = all.filter(|name| name != ".git").collect();
    all.sort();
    all
}

// D1: an undo goes the same way.
#[tokio::test]
async fn an_undo_puts_aside_what_only_the_copy_has() {
    let (_user, _data, area, mirror) = imported("aside-undo").await;
    put(&mirror, "草稿.txt", b"x");
    let head = git_text(&mirror, &["rev-parse", "HEAD"]);
    out::mark_back(&area).await.unwrap();
    assert_ne!(git_text(&mirror, &["rev-parse", "HEAD"]), head);
    assert_eq!(aside(&area), owned(&[("草稿.txt", "x")]));
    assert!(news(area.base()).is_some());
    let backs = [out::Back { rel: "a.txt".into(), old: None }];
    assert!(out::take_back(&area, &backs).await.unwrap());
    assert!(!mirror.join("a.txt").exists());
    assert_eq!((aside(&area).len(), news(area.base())), (1, None));
}

// D1: git answers everything but what is there.
#[tokio::test]
async fn a_list_that_did_not_come_is_not_an_empty_one() {
    use crate::worktree::answers::staged;
    let (user, _data, area, mirror) = imported("aside-no-list").await;
    put(&mirror, "草稿.txt", b"x");
    put(&user, "a.txt", b"new");
    let silent = staged::stage(staged::end("killed"), staged::asked_in(&mirror, &["status"]));
    assert!(matches!(sync_plain(&area, &ScanOptions::v1(), &Native).await, Err(MirrorError::GitSilent { .. })));
    assert!(matches!(clear_the_way(&area, &mirror, "HEAD", &Native, Known::Nothing).await, Err(MirrorError::GitSilent { .. })));
    assert_eq!(fs::read(mirror.join("草稿.txt")).unwrap(), b"x");
    drop(silent);
    sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    assert_eq!(aside(&area), owned(&[("草稿.txt", "x")]));
}

// D1: `git status` answers, then `ls-tree` for the base commit goes silent: nothing is cleared or moved aside,
// and the error stays `GitSilent`. When `ls-tree` exits non-zero instead, it is `MirrorError::Git`.
#[tokio::test]
async fn a_silent_ls_tree_in_clear_the_way_is_git_silent_and_keeps_files_untouched() {
    use crate::process::pretend::{End, in_dir, pretend};

    let (user, _data, area, mirror) = imported("aside-ls-tree-silent").await;
    put(&mirror, "草稿.txt", b"only-here");
    put(&user, "a.txt", b"new");

    for end in [End::TimedOut, End::Killed] {
        let silence = pretend(end, in_dir(&mirror, &["ls-tree"]));
        let cleared = clear_the_way(&area, &mirror, "HEAD", &Native, Known::Nothing).await;
        assert!(matches!(cleared, Err(MirrorError::GitSilent { .. })), "{end:?}: {cleared:?}");
        let synced = sync_plain(&area, &ScanOptions::v1(), &Native).await;
        assert!(matches!(synced, Err(MirrorError::GitSilent { .. })), "{end:?}: {synced:?}");
        assert_eq!(fs::read(mirror.join("草稿.txt")).unwrap(), b"only-here", "{end:?}");
        assert_eq!(aside(&area), Vec::new(), "{end:?}: nothing may be moved aside");
        assert!(silence.hits() >= 2, "{end:?}: expected ls-tree to be hit twice, got {}", silence.hits());
    }

    // Control: non-zero exit from `ls-tree` maps to `MirrorError::Git`, still without touching the copy's files.
    let failed = pretend(End::Exited(1), in_dir(&mirror, &["ls-tree"]));
    let cleared = clear_the_way(&area, &mirror, "HEAD", &Native, Known::Nothing).await;
    assert!(matches!(cleared, Err(MirrorError::Git(_))), "exit 1: {cleared:?}");
    let synced = sync_plain(&area, &ScanOptions::v1(), &Native).await;
    assert!(matches!(synced, Err(MirrorError::Git(_))), "exit 1: {synced:?}");
    assert_eq!(fs::read(mirror.join("草稿.txt")).unwrap(), b"only-here");
    assert_eq!(aside(&area), Vec::new());
    assert!(failed.hits() >= 2, "expected control ls-tree to be hit twice, got {}", failed.hits());
    drop(failed);

    sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    assert_eq!(aside(&area), owned(&[("草稿.txt", "only-here")]));
}
