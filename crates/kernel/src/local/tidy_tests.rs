use std::fs;

use super::*;
use crate::orchestrator::local_run_tests::{Fixture, files as contents, git as run_git};

async fn project(f: &Fixture) -> LocalProject {
    f.state.db.call(|conn| Ok(registry::list(conn)?.remove(0))).await.map_err(|e| e.message).unwrap()
}

/// Every object of the copy, whether anything refers to it or not.
async fn objects(f: &Fixture) -> Vec<String> {
    let listed = run_git(&f.mirror, &["cat-file", "--batch-all-objects", "--batch-check=%(objectname) %(objecttype) %(objectsize)"]).await;
    listed.lines().map(str::to_string).collect()
}

fn loose(f: &Fixture) -> usize {
    let dirs = fs::read_dir(f.mirror.join(".git/objects")).unwrap().map(|e| e.unwrap());
    dirs.filter(|d| d.file_name().len() == 2).map(|d| fs::read_dir(d.path()).unwrap().count()).sum()
}

#[tokio::test(flavor = "multi_thread")]
async fn packing_a_copy_gives_up_no_object_and_touches_no_file() {
    let f = Fixture::new("tidy").await;
    // What nothing refers to: a member's commit whose work tree and branch are gone.
    let tree = run_git(&f.mirror, &["rev-parse", "HEAD^{tree}"]).await;
    let lost = run_git(&f.mirror, &["commit-tree", &tree, "-m", "not delivered"]).await;
    // One pack as well, so that both kinds are there.
    run_git(&f.mirror, &["repack", "-q", "-d"]).await;
    let loose_one = run_git(&f.mirror, &["commit-tree", &tree, "-m", "not delivered either"]).await;
    let (before, head, status) = (objects(&f).await, f.head().await, run_git(&f.mirror, &["status", "--porcelain"]).await);
    let (user, refs) = (contents(&f.user), run_git(&f.mirror, &["show-ref"]).await);
    assert!(loose(&f) > 0);

    let row = project(&f).await;
    assert_eq!(tidy(&f.state, &row, MANY_LOOSE).await, Ok(Tidied::NotNeeded), "a small copy is left as it is");
    assert_eq!(tidy(&f.state, &row, 1).await, Ok(Tidied::Packed));
    assert_eq!(loose(&f), 0);
    assert_eq!(objects(&f).await, before, "every object is still there");
    for commit in [&lost, &loose_one] {
        assert_eq!(run_git(&f.mirror, &["cat-file", "-t", commit]).await, "commit");
    }
    assert_eq!((f.head().await, run_git(&f.mirror, &["show-ref"]).await), (head, refs));
    assert_eq!(run_git(&f.mirror, &["status", "--porcelain"]).await, status);
    assert_eq!(contents(&f.user), user);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_in_use_or_with_leftovers_is_not_packed() {
    let f = Fixture::new("tidy-busy").await;
    let row = project(&f).await;
    let before = contents(&f.mirror.join(".git/objects"));
    let turn = work::claim(&f.state, &row, false).await.map_err(|e| e.message).unwrap();
    assert_eq!(tidy(&f.state, &row, 1).await, Ok(Tidied::InUse));
    drop(turn);
    // A run that works in another process.
    let run = crate::local::lock::run(&f.state.data_dir, &row.id, "run_x").unwrap().unwrap();
    assert_eq!(tidy(&f.state, &row, 1).await, Ok(Tidied::InUse));
    drop(run);
    // What an attempt that was stopped left: no second one on top of it.
    let left = f.mirror.join(".git/objects/pack/tmp_pack_left");
    fs::create_dir_all(left.parent().unwrap()).unwrap();
    fs::write(&left, "x").unwrap();
    assert_eq!(tidy(&f.state, &row, 1).await, Ok(Tidied::NotNeeded));
    fs::remove_file(&left).unwrap();
    assert_eq!(contents(&f.mirror.join(".git/objects")), before);
    assert_eq!(tidy(&f.state, &row, 1).await, Ok(Tidied::Packed));
}
