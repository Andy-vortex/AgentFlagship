//! Whether the user has changed the files a run changed (design 4.8, `delivery.rs`). Only reads the
//! user's folder, and never opens a file that is only in the cloud.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use sha1::{Digest, Sha1};

use super::mirror::Source;
use super::scan::Native;
use crate::worktree;

const GIT_LIMIT: Duration = Duration::from_secs(15);

/// One file of the run: its blob before and after, `None` where it does not exist.
#[derive(Debug, PartialEq)]
struct Change {
    rel: String,
    before: Option<String>,
    after: Option<String>,
}

/// `git diff --raw -z`: `:<mode> <mode> <blob> <blob> <status>` NUL path NUL, for every file.
fn parse(raw: &str) -> Option<Vec<Change>> {
    let mut fields = raw.split_terminator('\0');
    let mut out = Vec::new();
    while let Some(head) = fields.next() {
        let rel = fields.next()?.to_string();
        let parts: Vec<&str> = head.strip_prefix(':')?.split(' ').collect();
        let &[_, _, before, after, _] = parts.as_slice() else { return None };
        let blob = |id: &str| (!id.bytes().all(|b| b == b'0')).then(|| id.to_string());
        out.push(Change { rel, before: blob(before), after: blob(after) });
    }
    Some(out)
}

/// The blob id git gives the file's bytes (sha1 without filters, as every mirror records them).
/// `None` when nothing is there; an error when it is not a plain file, is only in the cloud, or
/// cannot be read.
fn blob_of(path: &Path, source: &dyn Source) -> io::Result<Option<String>> {
    let stamp = match source.stamp(path) {
        Ok(stamp) => stamp,
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => return Ok(None),
        Err(e) => return Err(e),
    };
    if !stamp.is_file || stamp.cloud {
        return Err(io::Error::other("not a readable plain file"));
    }
    let mut file = source.read(path)?;
    let mut sha = Sha1::new();
    sha.update(format!("blob {}\0", stamp.len));
    let mut buf = vec![0u8; 256 * 1024];
    let mut read = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        sha.update(&buf[..n]);
        read += n as u64;
    }
    if read != stamp.len {
        return Err(io::Error::other("changed while it was read"));
    }
    Ok(Some(crate::util::hex(&sha.finalize())))
}

/// Whether a folder on the way from `folder` to `rel` is a link now: what is behind it is not the
/// user's folder (the scan never follows one), so nothing there is read.
fn behind_a_link(folder: &Path, rel: &str) -> bool {
    let mut path = folder.to_path_buf();
    let Some((parents, _)) = rel.rsplit_once('/') else { return false };
    parents.split('/').any(|part| {
        path.push(part);
        fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink())
    })
}

/// The files whose content in `folder` is neither the one before the run nor the one after it. A
/// file that cannot be read counts as changed: nobody can say it is still the same.
fn changed_in(folder: &Path, changes: &[Change], source: &dyn Source) -> Vec<String> {
    let differs = |c: &&Change| {
        let path = c.rel.split('/').fold(folder.to_path_buf(), |p, part| p.join(part));
        behind_a_link(folder, &c.rel) || blob_of(&path, source).map_or(true, |now| now != c.before && now != c.after)
    };
    changes.iter().filter(differs).map(|c| c.rel.clone()).collect()
}

/// The files a local folder run changed that the user has changed too since the plan was approved;
/// empty, without looking at anything, for every other run.
pub async fn user_changed(run: &Value) -> Result<Vec<String>, String> {
    if run["targetKind"] != super::work::LOCAL_FOLDER {
        return Ok(Vec::new());
    }
    let text = |key: &str| run[key].as_str().unwrap_or_default();
    let (base, candidate) = (text("originalSha"), text("candidateSha"));
    let args = ["diff", "--raw", "-z", "--no-abbrev", "--no-renames", "--no-ext-diff", "--no-textconv", base, candidate, "--"];
    let out = worktree::git_limited(Path::new(text("workspace")), &args, GIT_LIMIT).await;
    if !out.ok {
        return Err(out.stderr.trim().to_string());
    }
    let changes = parse(&out.stdout).ok_or("git diff --raw: unexpected output")?;
    let folder = PathBuf::from(text("workspaceKey"));
    tokio::task::spawn_blocking(move || {
        if !fs::metadata(&folder).is_ok_and(|m| m.is_dir()) {
            return Err("the folder is gone".to_string());
        }
        Ok(changed_in(&folder, &changes, &Native))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::scan::Probe;
    use crate::util::test_dir;

    const HELLO: &str = "ce013625030ba8dba906f756967f9e9ca394464a"; // git hash-object of "hello\n"

    #[test]
    fn raw_diff_lines_are_read_exactly() {
        let zero = "0".repeat(40);
        let raw = format!(":100644 000000 {HELLO} {zero} D\0a b/中.txt\0:000000 100644 {zero} {HELLO} A\0新.txt\0");
        let expected = vec![
            Change { rel: "a b/中.txt".into(), before: Some(HELLO.into()), after: None },
            Change { rel: "新.txt".into(), before: None, after: Some(HELLO.into()) },
        ];
        assert_eq!(parse(&raw).unwrap(), expected);
        assert_eq!(parse("").unwrap(), []);
        for bad in ["x\0a\0", ":100644 100644 a M\0a\0", ":100644 100644 a b M\0"] {
            assert!(parse(bad).is_none(), "{bad:?}");
        }
    }

    /// Says one file is only in the cloud and fails the test when it is opened.
    struct Cloudy;
    impl Probe for Cloudy {
        fn open(&self, _: &Path) -> io::Result<()> {
            panic!("a cloud file was opened")
        }
        fn attributes(&self, _: &Path, _: &fs::Metadata) -> u32 {
            crate::local::scan::CLOUD_ATTRIBUTES
        }
    }
    impl Source for Cloudy {
        fn read(&self, _: &Path) -> io::Result<fs::File> {
            panic!("a cloud file was read")
        }
    }

    #[test]
    fn a_folder_replaced_by_a_link_counts_as_changed_and_is_not_followed() {
        let (dir, other) = (test_dir("drift-link"), test_dir("drift-link-other"));
        for root in [&dir, &other] {
            fs::create_dir_all(root.join("sub/deep")).unwrap();
            fs::write(root.join("sub/deep/a.txt"), "hello\n").unwrap();
        }
        let change = [Change { rel: "sub/deep/a.txt".into(), before: Some(HELLO.into()), after: None }];
        assert!(changed_in(&dir, &change, &Native).is_empty());
        fs::remove_dir_all(dir.join("sub")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(other.join("sub"), dir.join("sub")).unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let mut link = std::process::Command::new("cmd");
            link.args(["/c", "mklink", "/J", "sub"]).arg(other.join("sub")).current_dir(&*dir).creation_flags(0x0800_0000);
            assert!(link.output().unwrap().status.success());
        }
        assert_eq!(fs::read(dir.join("sub/deep/a.txt")).unwrap(), b"hello\n", "the same bytes behind the link");
        assert_eq!(changed_in(&dir, &change, &Native), ["sub/deep/a.txt"]);
    }

    #[test]
    fn only_content_that_is_neither_side_counts() {
        let dir = test_dir("drift");
        fs::write(dir.join("a.txt"), "hello\n").unwrap();
        let change = |before: Option<&str>, after: Option<&str>| {
            [Change { rel: "a.txt".into(), before: before.map(str::to_string), after: after.map(str::to_string) }]
        };
        let other = "1".repeat(40);
        let now = |c: &[Change]| changed_in(&dir, c, &Native);
        assert!(now(&change(Some(HELLO), Some(&other))).is_empty(), "still the old content");
        assert!(now(&change(Some(&other), Some(HELLO))).is_empty(), "already the new content");
        assert_eq!(now(&change(Some(&other), Some(&other))), ["a.txt"]);
        assert_eq!(now(&change(None, Some(&other))), ["a.txt"], "the user made a file of that name");
        assert_eq!(changed_in(&dir, &change(Some(HELLO), None), &Cloudy), ["a.txt"], "a cloud file cannot be checked");
        fs::remove_file(dir.join("a.txt")).unwrap();
        assert_eq!(now(&change(Some(HELLO), Some(&other))), ["a.txt"], "the user deleted it");
        assert!(now(&change(Some(HELLO), None)).is_empty());
        fs::create_dir(dir.join("a.txt")).unwrap();
        assert_eq!(now(&change(Some(HELLO), Some(&other))), ["a.txt"], "a folder took its place");
    }
}
