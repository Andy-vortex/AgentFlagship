use super::*;
use crate::local::scan::Native;
use crate::util;

async fn copy_with(label: &str, files: &[(String, Vec<u8>)]) -> (util::TestDir, util::TestDir, Area) {
    let user = util::test_dir(&format!("{label}-user"));
    let data = util::test_dir(&format!("{label}-data"));
    let area = Area::new(&data.join("p1"), &user).unwrap();
    write_all(&user, files);
    import(&area, &ScanOptions::v1(), &Native, None, &AtomicBool::new(false), &mut |_, _, _| {}).await.unwrap();
    (user, data, area)
}

fn write_all(dir: &Path, files: &[(String, Vec<u8>)]) {
    for (rel, bytes) in files {
        let path = under(dir, rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
}

async fn commit_all(mirror: &Path) -> String {
    git(mirror, &["add", "--all", "--force", "--", "."], SYNC_GIT_LIMIT).await.unwrap();
    git(mirror, &["commit", "--quiet", "--no-verify", "-m", "x"], SYNC_GIT_LIMIT).await.unwrap();
    head(mirror).await.unwrap()
}

// A git that is fed is as silent as any other: nothing is known to be wrong with the copy.
#[tokio::test(flavor = "multi_thread")]
async fn a_silent_git_that_is_fed_is_not_a_broken_copy() {
    use crate::process::pretend::{End, in_dir, pretend};
    let (_user, _data, area) = copy_with("out-silent", &[("a.txt".into(), b"a".to_vec())]).await;
    let mirror = area.mirror();
    let from = head(&mirror).await.unwrap();
    fs::write(mirror.join("a.txt"), "b").unwrap();
    let to = commit_all(&mirror).await;
    let blobs = || async { changes(&mirror, &from, &to).await.unwrap().into_iter().filter_map(|c| c.before.map(|(_, b)| b)).collect() };
    let old: BTreeSet<String> = blobs().await;
    for (end, ended) in [(End::TimedOut, Ended::TimedOut), (End::Stopped, Ended::Stopped), (End::NotStarted, Ended::Broken)] {
        let silence = pretend(end, in_dir(&mirror, &["cat-file"]));
        let error = export(&area, &old).await.unwrap_err();
        assert_eq!(silence.hits(), 1);
        assert!(matches!(&error, MirrorError::GitSilent { silent, .. } if silent.ended == ended), "{error:?}");
    }
    // One that ran and said no is not silent.
    let error = export(&area, &["0".repeat(40)].into()).await.unwrap_err();
    assert!(matches!(&error, MirrorError::Git(_)), "{error:?}");
}

// What leaves the copy is what is written into the user's folder: not one byte may differ.
#[tokio::test(flavor = "multi_thread")]
async fn contents_leave_the_copy_byte_for_byte_and_come_back() {
    let mut old: Vec<(String, Vec<u8>)> = vec![
        ("空.txt".into(), vec![]),
        ("a b/换行.txt".into(), b"1\r\n2\n\n".to_vec()),
        ("像头.txt".into(), b"0123456789012345678901234567890123456789 blob 3\nabc\n".to_vec()),
        ("二进制.bin".into(), (0..70_000u32).map(|n| (n * 7 % 256) as u8).collect()),
        ("不是文字.txt".into(), vec![0xff, 0xfe, 0, b'\n', 0xc3]),
    ];
    // Lengths around those of the pipe's reads.
    old.extend((0..60).map(|n| (format!("多/{n}.txt"), vec![b'x'; 16_300 + n * 3])));
    let (_user, _data, area) = copy_with("out-bytes", &old).await;
    let mirror = area.mirror();
    let from = head(&mirror).await.unwrap();
    let new: Vec<(String, Vec<u8>)> = old.iter().map(|(rel, b)| (rel.clone(), [b"new ", b.as_slice()].concat())).collect();
    write_all(&mirror, &new);
    fs::write(mirror.join("多出来的.txt"), "+").unwrap();
    let to = commit_all(&mirror).await;
    let changed = changes(&mirror, &from, &to).await.unwrap();
    assert_eq!(changed.len(), old.len() + 1);
    let blobs: BTreeSet<String> = changed.iter().filter_map(|c| c.before.as_ref().map(|(_, blob)| blob.clone())).collect();
    let files = export(&area, &blobs).await.unwrap();
    assert_eq!(files.len(), blobs.len());
    let bytes: BTreeMap<&str, &Vec<u8>> = old.iter().map(|(rel, bytes)| (rel.as_str(), bytes)).collect();
    let mut backs = Vec::new();
    for change in changed {
        let old = change.before.map(|(mode, blob)| {
            assert_eq!(&fs::read(&files[&blob]).unwrap(), bytes[change.rel.as_str()], "{}", change.rel);
            (mode, blob.clone(), Some(files[&blob].clone()))
        });
        backs.push(Back { rel: change.rel, old });
    }
    assert!(take_back(&area, &backs).await.unwrap());
    assert!(changes(&mirror, &from, "HEAD").await.unwrap().is_empty());
    assert!(!mirror.join("多出来的.txt").exists());
    for (rel, bytes) in &old {
        assert_eq!(&fs::read(under(&mirror, rel)).unwrap(), bytes, "{rel}");
    }
    // A kept file that is not what it says stops it, and nothing is committed.
    let before = head(&mirror).await.unwrap();
    let (mode, blob, path) = backs.iter().find_map(|b| b.old.clone()).unwrap();
    fs::write(path.as_ref().unwrap(), "别的").unwrap();
    let wrong = [Back { rel: "空.txt".into(), old: Some((mode, blob, path)) }];
    assert!(matches!(take_back(&area, &wrong).await, Err(MirrorError::Unclean(_))));
    assert_eq!(head(&mirror).await.unwrap(), before);
    drop_export(&area).unwrap();
}

// A blob the copy does not have is an error, not a file that is missing from the result.
#[tokio::test(flavor = "multi_thread")]
async fn a_content_the_copy_does_not_have_is_an_error() {
    let (_user, _data, area) = copy_with("out-missing", &[("a.txt".into(), b"a".to_vec())]).await;
    let blobs = BTreeSet::from(["1".repeat(40)]);
    assert!(matches!(export(&area, &blobs).await, Err(MirrorError::Git(_))));
}

// Members work in work trees of the same repository, where `git replace` can put another content in the
// place of a blob: what is written is what the name says, or nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_replaced_content_never_leaves_the_copy() {
    let (_user, _data, area) =
        copy_with("out-replaced", &[("a.txt".into(), b"the real one".to_vec()), ("b.txt".into(), b"another".to_vec())]).await;
    let mirror = area.mirror();
    let blob = async |rel: &str| git(&mirror, &["rev-parse", &format!("HEAD:{rel}")], SYNC_GIT_LIMIT).await.unwrap().trim().to_string();
    let (real, other) = (blob("a.txt").await, blob("b.txt").await);
    git(&mirror, &["replace", &real, &other], SYNC_GIT_LIMIT).await.unwrap();
    let files = export(&area, &BTreeSet::from([real.clone()])).await.unwrap();
    assert_eq!(fs::read(&files[&real]).unwrap(), b"the real one");
    drop_export(&area).unwrap();
    let dir = area.base().join(EXPORT_DIR);
    area.make_dir(&dir).unwrap();
    let mut wrong = Unpacking { area: area.clone(), dir, left: vec![real.clone()], header: Vec::new(), open: None, failed: None };
    assert!(matches!(wrong.take(format!("{real} blob 7\nanother\n").as_bytes()), Err(MirrorError::Git(_))));
    drop_export(&area).unwrap();
}

// The end of a run takes its candidate's folder out of `.git/worktrees` while an undo looks for links.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_goes_while_the_copy_is_looked_through_stops_nothing() {
    let (_user, _data, area) = copy_with("out-gone", &[("a.txt".into(), b"a".to_vec())]).await;
    let git_dir = area.mirror().join(".git");
    let going = git_dir.join("worktrees").join("checkout");
    fs::create_dir_all(going.join("logs")).unwrap();
    let mut met = false;
    let looked = area.free_of_links_by(&mut |dir| {
        if dir == going {
            met = true;
            fs::remove_dir_all(dir)?;
        }
        fs::read_dir(dir)
    });
    looked.unwrap();
    assert!(met);
    // A folder in it that is there but cannot be read is not one that is gone.
    let shut = git_dir.join("worktrees").join("shut");
    fs::create_dir_all(&shut).unwrap();
    for shut in [shut, git_dir.join("refs")] {
        let mut met = false;
        let looked = area.free_of_links_by(&mut |dir| {
            if dir == shut {
                met = true;
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            fs::read_dir(dir)
        });
        assert!(met && looked.is_err(), "{}", shut.display());
    }
    // The copy itself, and any other trouble, still counts.
    for lost in [area.mirror(), git_dir] {
        let kind = if lost.ends_with(".git") { io::ErrorKind::NotFound } else { io::ErrorKind::PermissionDenied };
        let looked = area.free_of_links_by(&mut |dir| if dir == lost { Err(kind.into()) } else { fs::read_dir(dir) });
        assert!(looked.is_err(), "{}", lost.display());
    }
}
