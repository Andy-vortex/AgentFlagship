use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

use sha1::Digest;
use sha2::Sha256;

use super::*;
use crate::local::scan::{GIB, Native, Thresholds, Tier};
use crate::util;

pub(super) fn put(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    path
}

/// A user folder, a data folder and the project area `<data>/p1` (not created yet).
pub(super) fn setup(label: &str) -> (util::TestDir, util::TestDir, Area) {
    let user = util::test_dir(&format!("{label}-user"));
    let data = util::test_dir(&format!("{label}-data"));
    let area = Area::new(&data.join("p1"), &user).unwrap();
    (user, data, area)
}

pub(super) async fn import_plain(area: &Area, options: &ScanOptions<'_>, source: &dyn Source) -> Result<Outcome, MirrorError> {
    import(area, options, source, None, &AtomicBool::new(false), &mut |_, _, _| {}).await
}

pub(super) async fn sync_plain(area: &Area, options: &ScanOptions<'_>, source: &dyn Source) -> Result<Outcome, MirrorError> {
    sync(area, options, source, None, &AtomicBool::new(false), &mut |_, _, _| {}).await
}

/// Runs git outside the kernel's process layer to look at a mirror (raw bytes, no window).
fn git_raw(dir: &Path, args: &[&str], env: &[(&str, &OsStr)]) -> std::process::Output {
    let mut cmd = std::process::Command::new("git");
    cmd.args(args).current_dir(dir).stdin(std::process::Stdio::null());
    for (k, v) in env {
        cmd.env(k, v);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    out
}

pub(super) fn git_text(dir: &Path, args: &[&str]) -> String {
    String::from_utf8(git_raw(dir, args, &[]).stdout).unwrap().trim_end().to_string()
}

pub(super) fn tracked(mirror: &Path) -> Vec<String> {
    let out = git_raw(mirror, &["ls-files", "-z"], &[]).stdout;
    let mut list: Vec<String> = String::from_utf8(out).unwrap().split('\0').filter(|s| !s.is_empty()).map(str::to_string).collect();
    list.sort();
    list
}

fn rels(report: &ScanReport) -> Vec<String> {
    report.files.iter().map(|e| e.rel.clone()).collect()
}

fn names(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = match fs::read_dir(dir) {
        Ok(read) => read.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect(),
        Err(_) => Vec::new(),
    };
    out.sort();
    out
}

#[derive(Debug, PartialEq)]
struct Node {
    kind: &'static str,
    len: u64,
    modified: Option<SystemTime>,
    read_only: bool,
    sha256: Option<String>,
    link: Option<PathBuf>,
}

/// Every entry under `root` (and `root` itself as ""): kind, size, modification time, read-only
/// flag, SHA-256 of the content (files, when `hash`) and the target of links. Never follows links.
fn snapshot(root: &Path, hash: bool) -> BTreeMap<String, Node> {
    let mut out = BTreeMap::new();
    let meta = fs::symlink_metadata(root).unwrap();
    out.insert(String::new(), Node { kind: "dir", len: 0, modified: meta.modified().ok(), read_only: false, sha256: None, link: None });
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, rel_dir)) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel = if rel_dir.is_empty() { name } else { format!("{rel_dir}/{name}") };
            let meta = fs::symlink_metadata(entry.path()).unwrap();
            let kind = meta.file_type();
            let node = if kind.is_symlink() {
                Node { kind: "link", len: 0, modified: None, read_only: false, sha256: None, link: fs::read_link(entry.path()).ok() }
            } else if kind.is_dir() {
                stack.push((entry.path(), rel.clone()));
                Node { kind: "dir", len: 0, modified: meta.modified().ok(), read_only: false, sha256: None, link: None }
            } else {
                let sha256 = if hash { fs::read(entry.path()).ok().map(|b| util::hex(&Sha256::digest(&b))) } else { None };
                Node {
                    kind: "file",
                    len: meta.len(),
                    modified: meta.modified().ok(),
                    read_only: meta.permissions().readonly(),
                    sha256,
                    link: None,
                }
            };
            out.insert(rel, node);
        }
    }
    out
}

/// Git's blob id of `bytes` (SHA-1 of `blob <len>\0` + bytes).
fn blob_id(bytes: &[u8]) -> String {
    let mut h = sha1::Sha1::new();
    h.update(format!("blob {}\0", bytes.len()).as_bytes());
    h.update(bytes);
    util::hex(&h.finalize())
}

pub(super) type MakeError = fn() -> io::Error;
pub(super) type AfterCopy = Box<dyn Fn(&str, u64) -> io::Result<()>>;

/// Reads like `Native`, with problems injected by file name.
#[derive(Default)]
pub(super) struct Fake {
    /// `Probe::open` fails (seen by the scan).
    pub(super) denied_at_scan: Vec<&'static str>,
    /// `Probe::attributes` says "only in the cloud" (seen by the scan).
    pub(super) cloud_at_scan: Vec<&'static str>,
    /// `Source::stamp` says "only in the cloud" (seen at copy time).
    pub(super) cloud_at_copy: Vec<&'static str>,
    /// `Source::stamp` fails as if the file were gone (seen at copy time).
    pub(super) gone_at_copy: Vec<&'static str>,
    /// `Source::read` fails with this error (seen at copy time).
    pub(super) unreadable: Vec<(&'static str, MakeError)>,
    /// The file's size seems to change during the first `n` copy attempts.
    pub(super) changing: Vec<(&'static str, u32)>,
    pub(super) stamps: RefCell<BTreeMap<String, u32>>,
    pub(super) copied_files: Cell<u64>,
    /// Runs after each file is in the mirror with (name, files so far).
    pub(super) after: Option<AfterCopy>,
}

fn named(path: &Path, list: &[&str]) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(|n| list.contains(&n))
}

impl Probe for Fake {
    fn attributes(&self, path: &Path, meta: &fs::Metadata) -> u32 {
        if named(path, &self.cloud_at_scan) { 0x0040_0000 } else { Native.attributes(path, meta) }
    }
    fn open(&self, path: &Path) -> io::Result<()> {
        if named(path, &self.denied_at_scan) {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied"));
        }
        Native.open(path)
    }
}

impl Source for Fake {
    fn stamp(&self, path: &Path) -> io::Result<Stamp> {
        if named(path, &self.gone_at_copy) {
            return Err(io::Error::from(io::ErrorKind::NotFound));
        }
        let mut stamp = Native.stamp(path)?;
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let call = {
            let mut calls = self.stamps.borrow_mut();
            let slot = calls.entry(name.clone()).or_insert(0);
            *slot += 1;
            *slot - 1
        };
        if let Some((_, n)) = self.changing.iter().find(|(c, _)| *c == name)
            && call % 2 == 1
            && call / 2 < *n
        {
            stamp.len += 1;
        }
        if self.cloud_at_copy.contains(&name.as_str()) {
            stamp.cloud = true;
        }
        Ok(stamp)
    }
    fn read(&self, path: &Path) -> io::Result<File> {
        if let Some((_, make)) = self.unreadable.iter().find(|(u, _)| named(path, &[u])) {
            return Err(make());
        }
        Native.read(path)
    }
    fn copied(&self, rel: &str) -> io::Result<()> {
        self.copied_files.set(self.copied_files.get() + 1);
        match &self.after {
            Some(f) => f(rel, self.copied_files.get()),
            None => Ok(()),
        }
    }
}

// L3: an import copies exactly the files the scan admitted, records one commit on main, and the
// user's folder is the same before and after, entry by entry.
#[tokio::test]
async fn import_copies_exactly_the_admitted_files_and_changes_nothing_in_the_folder() {
    let (user, _data, area) = setup("l3-import");
    put(&user, "a.txt", b"alpha\n");
    put(&user, "\u{4e2d}\u{6587} \u{76ee}\u{5f55}/\u{6587}\u{4ef6} 1.txt", "\u{4f60}\u{597d}".as_bytes());
    put(&user, "empty.txt", b"");
    let ro = put(&user, "ro.txt", b"read only");
    let mut perm = fs::metadata(&ro).unwrap().permissions();
    perm.set_readonly(true);
    fs::set_permissions(&ro, perm).unwrap();
    put(&user, "node_modules/x.js", b"ignored");
    put(&user, ".env", b"SECRET=1");
    put(&user, ".gitignore", b"*.log\n");
    put(&user, "keep.log", b"kept by the user's rule");
    put(&user, "other.log", b"ignored by .gitignore");
    // Over 260 characters below the mirror on any machine: core.longpaths must be on.
    let deep = format!("deep/{}/{}/{}/{}/{}/file.txt", "d".repeat(50), "e".repeat(50), "f".repeat(50), "g".repeat(50), "h".repeat(50));
    put(&user, &deep, b"deep");
    let before = snapshot(&user, true);
    let user_rules = vec!["!keep.log".to_string()];
    let mut options = ScanOptions::v1();
    options.user_rules = &user_rules;

    let outcome = import_plain(&area, &options, &Native).await.unwrap();
    let mirror = area.mirror();
    let mut expected = vec![
        ".gitignore".to_string(),
        "a.txt".to_string(),
        deep.clone(),
        "empty.txt".to_string(),
        "keep.log".to_string(),
        "ro.txt".to_string(),
        "\u{4e2d}\u{6587} \u{76ee}\u{5f55}/\u{6587}\u{4ef6} 1.txt".to_string(),
    ];
    expected.sort();
    assert_eq!(rels(&outcome.report), expected);
    assert_eq!(tracked(&mirror), expected);
    assert_eq!((outcome.copied, outcome.committed, outcome.deleted), (7, true, 0));
    assert!(outcome.skipped.is_empty());
    for rel in &expected {
        let theirs = fs::read(under(&user, rel)).unwrap();
        assert_eq!(fs::read(under(&mirror, rel)).unwrap(), theirs, "{rel}");
        assert!(!fs::metadata(under(&mirror, rel)).unwrap().permissions().readonly(), "{rel} is read-only in the mirror");
    }
    assert_eq!(git_text(&mirror, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
    assert_eq!(git_text(&mirror, &["rev-parse", "HEAD"]), outcome.head);
    assert_eq!(git_text(&mirror, &["status", "--porcelain"]), "");
    assert_eq!(names(area.base()), vec![MIRROR_DIR.to_string()]);
    assert_eq!(snapshot(&user, true), before, "the import changed the user's folder");

    assert!(matches!(import_plain(&area, &options, &Native).await, Err(MirrorError::AlreadyImported)));
    assert_eq!(snapshot(&user, true), before);
}

// L3 (ruling L5-1): whatever the user's .gitattributes asks (CRLF, LFS, ident, re-encoding), every
// blob is the user's bytes; `git cat-file blob` gives them back; and a hostile global git config
// changes nothing.
#[tokio::test]
async fn the_round_trip_is_byte_for_byte_whatever_the_attributes_say() {
    let (user, data, area) = setup("l3-roundtrip");
    put(
        &user,
        ".gitattributes",
        b"* text=auto eol=crlf\n*.bin filter=lfs diff=lfs merge=lfs -text\n*.id ident\n*.u16 working-tree-encoding=UTF-16\n",
    );
    put(&user, "crlf.txt", b"one\r\ntwo\r\n");
    put(&user, "lf.txt", b"one\ntwo\n");
    put(&user, "mixed.txt", b"a\r\nb\nc\r");
    put(&user, "data.bin", &[0u8, 1, 2, b'\r', b'\n', 255, 0, b'\n']);
    put(&user, "keyword.id", b"$Id$\r\n");
    put(&user, "text.u16", b"plain ascii\r\n");
    let before = snapshot(&user, true);
    let outcome = import_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    let mirror = area.mirror();
    assert_eq!(outcome.copied, 7);

    let listing = git_raw(&mirror, &["ls-tree", "-r", "-z", "HEAD"], &[]).stdout;
    let mut seen = 0;
    for line in listing.split(|b| *b == 0).filter(|l| !l.is_empty()) {
        let line = std::str::from_utf8(line).unwrap();
        let (meta, rel) = line.split_once('\t').unwrap();
        let sha = meta.split(' ').nth(2).unwrap();
        let theirs = fs::read(under(&user, rel)).unwrap();
        assert_eq!(git_raw(&mirror, &["cat-file", "blob", sha], &[]).stdout, theirs, "{rel}: cat-file differs");
        assert_eq!(sha, blob_id(&theirs), "{rel}: blob id");
        let path = under(&user, rel);
        assert_eq!(git_text(&mirror, &["hash-object", "--no-filters", path.to_str().unwrap()]), sha, "{rel}: hash-object");
        seen += 1;
    }
    assert_eq!(seen, 7);
    assert_eq!(git_text(&mirror, &["rev-parse", "--show-object-format"]), "sha1");

    // A hostile global config: CRLF conversion, a failing required LFS filter, an attributes file
    // asking for text. Re-reading every file under it must find nothing to change.
    let attrs = put(&data, "hostile-attributes", b"* text eol=crlf\n");
    let global = put(
        &data,
        "hostile-gitconfig",
        format!(
            "[core]\n\tautocrlf = true\n\teol = crlf\n\tattributesFile = {}\n[filter \"lfs\"]\n\tclean = git-lfs-not-here clean -- %f\n\tsmudge = git-lfs-not-here smudge -- %f\n\trequired = true\n",
            attrs.to_string_lossy().replace('\\', "/")
        )
        .as_bytes(),
    );
    let env: [(&str, &OsStr); 2] = [("GIT_CONFIG_GLOBAL", global.as_os_str()), ("GIT_CONFIG_NOSYSTEM", OsStr::new("1"))];
    git_raw(&mirror, &["add", "--renormalize", "--", "."], &env);
    assert_eq!(git_raw(&mirror, &["status", "--porcelain"], &env).stdout, b"");
    assert_eq!(snapshot(&user, true), before);
}

// L3: every mirror carries the fixed settings, attributes, exclude list and empty hooks folder.
#[tokio::test]
async fn every_mirror_has_the_fixed_settings() {
    let (user, _data, area) = setup("l3-config");
    put(&user, "a.txt", b"a");
    let disabled = vec!["coverage/".to_string()];
    let user_rules = vec!["drafts/".to_string(), "!drafts/keep.md".to_string()];
    let mut options = ScanOptions::v1();
    options.disabled_rules = &disabled;
    options.user_rules = &user_rules;
    import_plain(&area, &options, &Native).await.unwrap();
    let mirror = area.mirror();
    // Written out here, not taken from FIXED_CONFIG: dropping a setting there must fail this test.
    let expected = [
        ("core.autocrlf", "false"),
        ("core.eol", "lf"),
        ("core.safecrlf", "false"),
        ("core.longpaths", "true"),
        ("core.precomposeunicode", "false"),
        ("core.quotepath", "false"),
        ("core.fsmonitor", "false"),
        ("user.name", "AgentOffice"),
        ("user.email", "agentoffice@localhost.invalid"),
        ("commit.gpgsign", "false"),
        ("tag.gpgsign", "false"),
        ("gc.auto", "0"),
        ("maintenance.auto", "false"),
        ("filter.lfs.required", "false"),
    ];
    assert_eq!(FIXED_CONFIG, &expected[..]);
    for (key, value) in expected {
        assert_eq!(git_text(&mirror, &["config", "--local", "--get", key]), value, "{key}");
    }
    let hooks = mirror.join(".git").join(NO_HOOKS);
    assert_eq!(PathBuf::from(git_text(&mirror, &["config", "--local", "--get", "core.hookspath"])), hooks);
    assert!(hooks.is_dir() && names(&hooks).is_empty());
    // Without them the user's global ignore list hides what members write, and their global attributes
    // (`merge=ours`) settle the conflicts of members: work is lost without a word.
    for (key, name) in [("core.excludesfile", "agentoffice-no-ignores"), ("core.attributesfile", "agentoffice-no-attributes")] {
        let list = mirror.join(".git").join(name);
        assert_eq!(PathBuf::from(git_text(&mirror, &["config", "--local", "--get", key])), list);
        assert_eq!(fs::read(&list).unwrap(), b"", "{name}");
    }
    #[cfg(windows)]
    assert_eq!(git_text(&mirror, &["config", "--local", "--get", "core.filemode"]), "false");
    assert_eq!(fs::read_to_string(mirror.join(".git/info/attributes")).unwrap(), "* -text -eol -filter -ident -working-tree-encoding\n");
    let exclude = fs::read_to_string(mirror.join(".git/info/exclude")).unwrap();
    let lines: Vec<&str> = exclude.lines().filter(|l| !l.starts_with('#')).collect();
    let mut expected: Vec<&str> = scan::DEFAULT_RULES.iter().copied().filter(|r| *r != "coverage/").collect();
    expected.extend(["drafts/", "!drafts/keep.md"]);
    assert_eq!(lines, expected);
    assert_eq!(git_text(&mirror, &["rev-parse", "--show-object-format"]), "sha1");
    assert_eq!(git_text(&mirror, &["symbolic-ref", "HEAD"]), "refs/heads/main");
    assert_eq!(
        git_text(&mirror, &["log", "-1", "--format=%an <%ae>|%cn <%ce>"]),
        format!("{0} <{1}>|{0} <{1}>", IDENTITY_NAME, IDENTITY_EMAIL)
    );
    assert!(!mirror.join(".git/hooks").exists(), "git init copied a template");
}

// L3: names reach git byte for byte as on the user's disk: a decomposed é stays decomposed (macOS
// would compose it with core.precomposeunicode on), a composed one stays composed.
#[tokio::test]
async fn names_are_recorded_byte_for_byte() {
    let (user, _data, area) = setup("l3-names");
    put(&user, "e\u{301}-decomposed.txt", b"d");
    put(&user, "\u{e9}-composed.txt", b"c");
    let before = snapshot(&user, true);
    let outcome = import_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    assert_eq!(tracked(&area.mirror()), rels(&outcome.report));
    assert_eq!(rels(&outcome.report), vec!["e\u{301}-decomposed.txt".to_string(), "\u{e9}-composed.txt".to_string()]);
    assert_eq!(snapshot(&user, true), before);
}

// L3: every git call names the mirror's repository: with the mirror's .git gone, a reset fails
// instead of reaching the Git repository the data folder sits in (a home folder kept in Git).
#[tokio::test]
async fn git_never_reaches_a_repository_around_the_data_folder() {
    let (user, data, area) = setup("l3-parent-repo");
    put(&user, "a.txt", b"a");
    git_raw(&data, &["init", "-q"], &[]);
    put(&data, "dotfile", b"committed");
    git_raw(&data, &["add", "dotfile"], &[]);
    git_raw(&data, &["-c", "user.name=T", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false", "commit", "-qm", "dot"], &[]);
    put(&data, "dotfile", b"edited, not committed");
    import_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    let mirror = area.mirror();
    fs::remove_dir_all(mirror.join(".git")).unwrap();
    put(&mirror, "stray.txt", b"x");
    let result = restore(&area, &mirror, "HEAD").await;
    assert!(matches!(result, Err(MirrorError::Git(_))), "{result:?}");
    assert_eq!(fs::read(data.join("dotfile")).unwrap(), b"edited, not committed", "git reset reached the outer repository");
    assert!(mirror.join("stray.txt").exists(), "git clean ran against the outer repository");
    assert!(matches!(sync_plain(&area, &ScanOptions::v1(), &Native).await, Err(MirrorError::NotImported)));
}

// L3: after a commit the mirror is checked against the files it should hold: a file git did not
// record (git drops some without an error) fails the operation.
#[tokio::test]
async fn the_record_is_checked_file_by_file() {
    let (user, _data, area) = setup("l3-verify");
    put(&user, "a.txt", b"a");
    import_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    let mirror = area.mirror();
    let mut expected: BTreeSet<String> = ["a.txt".to_string()].into();
    verify(&mirror, &expected, SMALL_GIT_LIMIT).await.unwrap();
    expected.insert("dropped.txt".to_string());
    assert!(matches!(verify(&mirror, &expected, SMALL_GIT_LIMIT).await, Err(MirrorError::Unclean(_))));
    expected.clear();
    assert!(matches!(verify(&mirror, &expected, SMALL_GIT_LIMIT).await, Err(MirrorError::Unclean(_))));
}

// L3: a hook placed in the mirror's default hooks folder never runs.
#[tokio::test]
async fn no_hook_runs_in_the_mirror() {
    let (user, data, area) = setup("l3-hooks");
    put(&user, "a.txt", b"a");
    import_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    let marker = data.join("hook-ran");
    let hook = put(
        &area.mirror(),
        ".git/hooks/post-commit",
        format!("#!/bin/sh\necho ran > '{}'\n", marker.to_string_lossy().replace('\\', "/")).as_bytes(),
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let _ = hook;
    put(&user, "a.txt", b"changed");
    let outcome = sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    assert!(outcome.committed);
    assert!(!marker.exists(), "a hook ran in the mirror");
}

// L3 (design 4.3): a file whose size or time changes while it is copied is tried three times with a
// pause, then left out and listed; one that settles is copied on the next try.
#[tokio::test]
async fn a_changing_file_is_tried_three_times_then_left_out() {
    let (user, _data, area) = setup("l3-changing");
    put(&user, "always.txt", b"busy");
    put(&user, "once.txt", b"settles");
    put(&user, "calm.txt", b"calm");
    let before = snapshot(&user, true);
    let fake = Fake { changing: vec![("always.txt", 3), ("once.txt", 1)], ..Fake::default() };
    let outcome = import_plain(&area, &ScanOptions::v1(), &fake).await.unwrap();
    assert_eq!(outcome.skipped, vec![Skipped { rel: "always.txt".into(), reason: CHANGING.into() }]);
    assert_eq!(tracked(&area.mirror()), vec!["calm.txt".to_string(), "once.txt".to_string()]);
    assert_eq!(fs::read(area.mirror().join("once.txt")).unwrap(), b"settles");
    let stamps = fake.stamps.borrow();
    assert_eq!((stamps["always.txt"], stamps["once.txt"], stamps["calm.txt"]), (6, 4, 2));
    assert!(copy_tmps_in(&area.mirror()).is_empty());
    assert_eq!(snapshot(&user, true), before);
}

// a09: the per-file limit holds for what is copied, not for what the scan saw.
#[tokio::test]
async fn a_file_that_grows_past_the_limit_after_the_scan_is_left_out() {
    let (user, _data, area) = setup("l4b-grown");
    for name in ["1.txt", "2.txt", "3.txt"] {
        put(&user, name, b"small");
    }
    let options = ScanOptions { single_file_bytes: 8, ..ScanOptions::v1() };
    // The first copied file makes the next one grow: to the limit, then past it.
    let grow = |bytes: &'static [u8]| {
        let user = user.to_path_buf();
        let after = move |_: &str, n: u64| if n == 1 { fs::write(user.join("2.txt"), bytes) } else { Ok(()) };
        Fake { after: Some(Box::new(after)), ..Fake::default() }
    };
    let outcome = import_plain(&area, &options, &grow(b"nine byte")).await.unwrap();
    assert_eq!(outcome.skipped, vec![Skipped { rel: "2.txt".into(), reason: NOW_TOO_LARGE.into() }]);
    assert_eq!(tracked(&area.mirror()), ["1.txt", "3.txt"]);
    assert!(!area.mirror().join("2.txt").exists());
    // A sync: exactly the limit comes in; past it, the copy keeps what it has.
    for (name, bytes) in [("1.txt", b"changed"), ("2.txt", b"seven b")] {
        put(&user, name, bytes);
    }
    let outcome = sync_plain(&area, &options, &grow(b"8 bytes!")).await.unwrap();
    assert_eq!((outcome.skipped, outcome.kept), (vec![], vec![]));
    assert_eq!(fs::read(area.mirror().join("2.txt")).unwrap(), b"8 bytes!");
    put(&user, "1.txt", b"again");
    put(&user, "2.txt", b"seven c");
    let outcome = sync_plain(&area, &options, &grow(b"nine byte")).await.unwrap();
    assert!(format!("{:?}{:?}", outcome.skipped, outcome.kept).contains("2.txt"));
    assert_eq!(fs::read(area.mirror().join("2.txt")).unwrap(), b"8 bytes!");
    assert_eq!(git_text(&area.mirror(), &["status", "--porcelain"]), "");
}

// L3: a file that cannot be read at copy time (in use, no permission, now only in the cloud) is
// listed; the rest is imported.
#[tokio::test]
async fn a_file_that_cannot_be_read_while_copying_is_listed() {
    let (user, _data, area) = setup("l3-unreadable");
    put(&user, "a.txt", b"a");
    put(&user, "busy.xlsx", b"b");
    put(&user, "cloud.docx", b"c");
    let before = snapshot(&user, true);
    #[cfg(windows)]
    let (in_use, reason): (fn() -> io::Error, &str) = (|| io::Error::from_raw_os_error(32), "正被其他程序占用，未纳入");
    #[cfg(not(windows))]
    let (in_use, reason): (fn() -> io::Error, &str) = (|| io::Error::from(io::ErrorKind::PermissionDenied), "没有读取权限，未纳入");
    let fake = Fake { unreadable: vec![("busy.xlsx", in_use)], cloud_at_copy: vec!["cloud.docx"], ..Fake::default() };
    let outcome = import_plain(&area, &ScanOptions::v1(), &fake).await.unwrap();
    assert_eq!(
        outcome.skipped,
        vec![Skipped { rel: "busy.xlsx".into(), reason: reason.into() }, Skipped { rel: "cloud.docx".into(), reason: NOW_CLOUD.into() }]
    );
    assert_eq!(tracked(&area.mirror()), vec!["a.txt".to_string()]);
    assert_eq!(snapshot(&user, true), before);
}

// L3 (Windows): a file another program locks after the scan is listed as in use, not waited for.
#[cfg(windows)]
#[tokio::test]
async fn a_file_locked_after_the_scan_is_listed_as_in_use() {
    use std::os::windows::fs::OpenOptionsExt;
    let (user, _data, area) = setup("l3-locked");
    put(&user, "a.txt", b"a");
    let later = put(&user, "later.xlsx", b"l");
    let before = snapshot(&user, true);
    let held: std::rc::Rc<RefCell<Option<File>>> = std::rc::Rc::default();
    let slot = held.clone();
    let fake = Fake {
        after: Some(Box::new(move |rel, _| {
            if rel == "a.txt" {
                *slot.borrow_mut() = Some(fs::OpenOptions::new().read(true).share_mode(0).open(&later)?);
            }
            Ok(())
        })),
        ..Fake::default()
    };
    let outcome = import_plain(&area, &ScanOptions::v1(), &fake).await.unwrap();
    drop(held.borrow_mut().take());
    assert_eq!(outcome.skipped, vec![Skipped { rel: "later.xlsx".into(), reason: "正被其他程序占用，未纳入".into() }]);
    assert_eq!(tracked(&area.mirror()), vec!["a.txt".to_string()]);
    assert_eq!(snapshot(&user, true), before);
}

// L3: a full disk while copying stops the import and leaves no half mirror behind.
#[tokio::test]
async fn a_full_disk_leaves_no_half_mirror() {
    let (user, _data, area) = setup("l3-diskfull");
    for i in 0..5 {
        put(&user, &format!("f{i}.txt"), b"x");
    }
    let before = snapshot(&user, true);
    let fake = Fake {
        after: Some(Box::new(|_, n| if n == 3 { Err(io::Error::from(io::ErrorKind::StorageFull)) } else { Ok(()) })),
        ..Fake::default()
    };
    let result = import_plain(&area, &ScanOptions::v1(), &fake).await;
    assert!(matches!(result, Err(MirrorError::DiskFull)), "{result:?}");
    assert!(names(area.base()).is_empty(), "left behind: {:?}", names(area.base()));
    assert_eq!(snapshot(&user, true), before);
    // The next try works.
    import_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    assert_eq!(tracked(&area.mirror()).len(), 5);
}

// L3: cancelling while copying leaves no half mirror behind.
#[tokio::test]
async fn cancelling_while_copying_leaves_no_half_mirror() {
    let (user, _data, area) = setup("l3-cancel");
    for i in 0..5 {
        put(&user, &format!("f{i}.txt"), b"x");
    }
    let before = snapshot(&user, true);
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let fake = Fake {
        after: Some(Box::new(move |_, n| {
            if n == 2 {
                flag.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            Ok(())
        })),
        ..Fake::default()
    };
    let result = import(&area, &ScanOptions::v1(), &fake, None, &cancel, &mut |_, _, _| {}).await;
    assert!(matches!(result, Err(MirrorError::Cancelled)), "{result:?}");
    assert_eq!(fake.copied_files.get(), 2);
    assert!(names(area.base()).is_empty(), "left behind: {:?}", names(area.base()));
    assert_eq!(snapshot(&user, true), before);
}

// L3: a git failure while recording leaves no half mirror; a folder left by a killed import is
// removed by the next one.
#[tokio::test]
async fn a_git_failure_leaves_no_half_mirror() {
    let (user, _data, area) = setup("l3-gitfail");
    put(&user, "a.txt", b"a");
    put(&user, "b.txt", b"b");
    let before = snapshot(&user, true);
    let base = area.base().to_path_buf();
    let fake = Fake {
        after: Some(Box::new(move |_, n| {
            if n == 2 {
                let staging = fs::read_dir(&base)?.flatten().find(|e| e.file_name().to_string_lossy().starts_with(STAGING_PREFIX)).unwrap();
                fs::write(staging.path().join(".git").join("index.lock"), b"")?;
            }
            Ok(())
        })),
        ..Fake::default()
    };
    let result = import_plain(&area, &ScanOptions::v1(), &fake).await;
    assert!(matches!(result, Err(MirrorError::Git(_))), "{result:?}");
    assert!(names(area.base()).is_empty(), "left behind: {:?}", names(area.base()));

    put(area.base(), &format!("{STAGING_PREFIX}killed/.git/HEAD"), b"ref: refs/heads/main\n");
    import_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    assert_eq!(names(area.base()), vec![MIRROR_DIR.to_string()]);
    assert_eq!(snapshot(&user, true), before);
}

// L3: only the user's approval (L2's `UserApproval`) lets a large folder in; a folder that grew past
// it asks again; a refused one stays out with any approval; nothing is written before the gate.
#[tokio::test]
async fn the_users_approval_is_the_only_way_in() {
    let (user, _data, area) = setup("l3-consent");
    let limits = Thresholds { direct_files: 2, direct_bytes: 1_000, confirm_files: 4, confirm_bytes: 2_000 };
    let mut options = ScanOptions::v1();
    options.thresholds = limits;
    for i in 0..3 {
        put(&user, &format!("f{i}.txt"), b"x");
    }
    let before = snapshot(&user, true);
    let result = import_plain(&area, &options, &Native).await;
    assert!(matches!(&result, Err(MirrorError::NeedsApproval(r)) if r.tier == Tier::NeedsConfirmation), "{result:?}");
    assert!(!area.base().exists(), "something was written before the approval");

    let seen = scan::scan(area.root(), &options, &Native, &AtomicBool::new(false), &mut |_, _| {}).unwrap();
    let yes = UserApproval::from_user_answer(&seen, "consent-text-sha256").unwrap();
    let outcome = import(&area, &options, &Native, Some(&yes), &AtomicBool::new(false), &mut |_, _, _| {}).await.unwrap();
    assert_eq!(outcome.copied, 3);
    assert_eq!(snapshot(&user, true), before);

    put(&user, "f3.txt", b"x");
    let head_before = git_text(&area.mirror(), &["rev-parse", "HEAD"]);
    let grown = sync(&area, &options, &Native, Some(&yes), &AtomicBool::new(false), &mut |_, _, _| {}).await;
    assert!(matches!(grown, Err(MirrorError::NeedsApproval(_))), "{grown:?}");
    put(&user, "f4.txt", b"x");
    let refused = sync(&area, &options, &Native, Some(&yes), &AtomicBool::new(false), &mut |_, _, _| {}).await;
    assert!(matches!(refused, Err(MirrorError::Refused(_))), "{refused:?}");
    assert_eq!(git_text(&area.mirror(), &["rev-parse", "HEAD"]), head_before);
    assert_eq!(tracked(&area.mirror()).len(), 3);

    // A Git repository is never imported; nothing is written.
    let (repo, _data2, area2) = setup("l3-consent-git");
    put(&repo, ".git/HEAD", b"ref: refs/heads/main\n");
    put(&repo, "a.txt", b"a");
    let result = import_plain(&area2, &ScanOptions::v1(), &Native).await;
    assert!(matches!(result, Err(MirrorError::Scan(ScanError::GitRepository { .. }))), "{result:?}");
    assert!(!area2.base().exists());
}

// L3: the data folder may not hold the user's folder nor lie inside it, and no write leaves the area.
#[tokio::test]
async fn the_data_folder_and_the_users_folder_never_overlap() {
    let user = util::test_dir("l3-overlap-user");
    put(&user, "a.txt", b"a");
    let before = snapshot(&user, true);
    assert!(matches!(Area::new(&user.join("data").join("p1"), &user), Err(MirrorError::Overlap)));
    assert!(matches!(Area::new(&user, &user), Err(MirrorError::Overlap)));
    assert!(matches!(Area::new(user.parent().unwrap(), &user), Err(MirrorError::Overlap)));
    assert!(matches!(Area::new(Path::new("relative/p1"), &user), Err(MirrorError::Outside(_))));
    assert!(matches!(Area::new(&user.join("..").join("elsewhere"), &user), Err(MirrorError::Outside(_))));

    let data = util::test_dir("l3-overlap-data");
    let area = Area::new(&data.join("p1"), &user).unwrap();
    assert!(matches!(area.put(&user.join("x.txt"), b"x"), Err(MirrorError::Outside(_))));
    assert!(matches!(area.make_dir(&user.join("newdir")), Err(MirrorError::Outside(_))));
    assert!(matches!(area.delete(&user.join("a.txt"), &user), Err(MirrorError::Outside(_))));
    assert!(matches!(area.put(&area.base().join("..").join("x.txt"), b"x"), Err(MirrorError::Outside(_))));
    assert!(matches!(area.drop_staging(&area.base().join("not-staging")), Err(MirrorError::Outside(_))));
    assert_eq!(snapshot(&user, true), before);
}

// L3: a sync copies only what changed (size or time), deletes what is gone, handles a file that
// became a folder and a folder that became a file, and makes no commit when nothing changed.
#[tokio::test]
async fn sync_records_only_what_changed() {
    let (user, _data, area) = setup("l3-sync");
    put(&user, "a.txt", b"old a");
    put(&user, "same.txt", b"same");
    put(&user, "old.txt", b"to be deleted");
    put(&user, "f", b"a file that becomes a folder");
    put(&user, "d/x.txt", b"a folder that becomes a file");
    let first = import_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    let mirror = area.mirror();
    let same_time = fs::metadata(mirror.join("same.txt")).unwrap().modified().unwrap();

    let a = put(&user, "a.txt", b"new a!");
    let later = SystemTime::now() + Duration::from_secs(5);
    fs::File::options().write(true).open(&a).unwrap().set_modified(later).unwrap();
    put(&user, "new.txt", b"new");
    fs::remove_file(user.join("old.txt")).unwrap();
    fs::remove_file(user.join("f")).unwrap();
    put(&user, "f/inner.txt", b"inside");
    fs::remove_dir_all(user.join("d")).unwrap();
    put(&user, "d", b"now a file");
    let before = snapshot(&user, true);

    let outcome = sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    assert!(outcome.committed);
    assert_ne!(outcome.head, first.head);
    assert_eq!((outcome.copied, outcome.deleted), (4, 3));
    let expected = vec!["a.txt", "d", "f/inner.txt", "new.txt", "same.txt"];
    assert_eq!(tracked(&mirror), expected);
    for rel in &expected {
        assert_eq!(fs::read(under(&mirror, rel)).unwrap(), fs::read(under(&user, rel)).unwrap(), "{rel}");
    }
    assert_eq!(fs::metadata(mirror.join("same.txt")).unwrap().modified().unwrap(), same_time, "an unchanged file was copied");
    assert_eq!(git_text(&mirror, &["status", "--porcelain"]), "");
    assert_eq!(git_text(&mirror, &["rev-list", "--count", "HEAD"]), "2");

    let again = sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    assert_eq!((again.committed, again.copied, again.deleted), (false, 0, 0));
    assert_eq!(again.head, outcome.head);
    assert_eq!(snapshot(&user, true), before);
}

// L3: a file that exists but cannot be read now (in use, no permission, only in the cloud) keeps its
// last content in the mirror; it is not deleted.
/// git takes a file with the size and the second it knows for unchanged (it compares no fractions), and
/// the copies carry the times of the user's files: the second of two such edits was never recorded.
#[tokio::test]
async fn an_edit_of_the_same_size_in_the_same_second_is_recorded() {
    let (user, _data, area) = setup("same-second");
    let second = SystemTime::UNIX_EPOCH + Duration::from_secs(1_760_000_000);
    let edit = |text: &str, millis: u64| {
        let path = put(&user, "a.txt", text.as_bytes());
        fs::File::options().write(true).open(path).unwrap().set_modified(second + Duration::from_millis(millis)).unwrap();
    };
    edit("0\n", 100);
    import_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    for (text, millis) in [("1\n", 300), ("2\n", 500), ("3\n", 700)] {
        edit(text, millis);
        let out = sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
        assert!(out.committed && out.copied == 1, "{text:?}: {out:?}");
        assert_eq!(git_raw(&area.mirror(), &["show", "HEAD:a.txt"], &[]).stdout, text.as_bytes());
        assert_eq!(git_text(&area.mirror(), &["status", "--porcelain"]), "");
    }
}

#[tokio::test]
async fn sync_keeps_what_cannot_be_read_now() {
    let (user, _data, area) = setup("l3-keep");
    put(&user, "a.txt", b"a");
    put(&user, "b.txt", b"b");
    put(&user, "c/d.txt", b"d");
    put(&user, "e.txt", b"e");
    let first = import_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    put(&user, "e.txt", b"e changed");
    let e = user.join("e.txt");
    fs::File::options().write(true).open(&e).unwrap().set_modified(SystemTime::now() + Duration::from_secs(5)).unwrap();
    let before = snapshot(&user, true);
    let fake = Fake {
        denied_at_scan: vec!["b.txt"],
        cloud_at_scan: vec!["c"],
        unreadable: vec![("e.txt", || io::Error::from(io::ErrorKind::PermissionDenied))],
        ..Fake::default()
    };
    let outcome = sync_plain(&area, &ScanOptions::v1(), &fake).await.unwrap();
    assert_eq!(outcome.kept, vec!["b.txt".to_string(), "c/d.txt".to_string(), "e.txt".to_string()]);
    assert_eq!((outcome.committed, outcome.deleted, outcome.copied), (false, 0, 0));
    assert_eq!(outcome.head, first.head);
    assert_eq!(tracked(&area.mirror()), vec!["a.txt", "b.txt", "c/d.txt", "e.txt"]);
    assert_eq!(fs::read(area.mirror().join("e.txt")).unwrap(), b"e");
    assert_eq!(snapshot(&user, true), before);
}

// L3: a sync that fails half way (full disk, git error) puts the mirror back at its commit, clean.
#[tokio::test]
async fn a_failed_sync_puts_the_mirror_back() {
    let (user, _data, area) = setup("l3-syncfail");
    for name in ["a.txt", "b.txt", "c.txt"] {
        put(&user, name, b"v1");
    }
    put(&user, "gone.txt", b"v1");
    let first = import_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    let mirror = area.mirror();
    for name in ["a.txt", "b.txt", "c.txt"] {
        let p = put(&user, name, b"v2 longer");
        fs::File::options().write(true).open(&p).unwrap().set_modified(SystemTime::now() + Duration::from_secs(5)).unwrap();
    }
    put(&user, "new.txt", b"new");
    fs::remove_file(user.join("gone.txt")).unwrap();
    let before = snapshot(&user, true);
    let fake = Fake {
        after: Some(Box::new(|_, n| if n == 2 { Err(io::Error::from(io::ErrorKind::StorageFull)) } else { Ok(()) })),
        ..Fake::default()
    };
    let result = sync_plain(&area, &ScanOptions::v1(), &fake).await;
    assert!(matches!(result, Err(MirrorError::DiskFull)), "{result:?}");
    assert_eq!(git_text(&mirror, &["rev-parse", "HEAD"]), first.head);
    assert_eq!(git_text(&mirror, &["status", "--porcelain", "--untracked-files=all", "--ignored"]), "");
    for name in ["a.txt", "b.txt", "c.txt", "gone.txt"] {
        assert_eq!(fs::read(mirror.join(name)).unwrap(), b"v1", "{name}");
    }
    assert!(!mirror.join("new.txt").exists());
    assert!(copy_tmps_in(&mirror).is_empty());
    assert_eq!(snapshot(&user, true), before);

    let outcome = sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    assert!(outcome.committed && !outcome.repaired);
    assert_eq!(tracked(&mirror), vec!["a.txt", "b.txt", "c.txt", "new.txt"]);
}

// L3: a mirror left unclean (an earlier run was killed) is reset before the sync; nothing of the
// leftover is recorded.
#[tokio::test]
async fn an_unclean_mirror_is_reset_before_a_sync() {
    let (user, _data, area) = setup("l3-unclean");
    put(&user, "a.txt", b"a");
    let first = import_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    let mirror = area.mirror();
    put(&mirror, "a.txt", b"half written");
    put(&mirror, "stray/left.txt", b"left over");
    let outcome = sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    assert!(outcome.repaired);
    assert_eq!(outcome.head, first.head);
    assert!(!outcome.committed);
    assert_eq!(tracked(&mirror), vec!["a.txt"]);
    assert_eq!(fs::read(mirror.join("a.txt")).unwrap(), b"a");
    assert!(!mirror.join("stray").exists());
}

// L3: names that would reach the mirror's own .git, and names that differ only in case (on
// case-insensitive disks), stay out and are listed.
#[tokio::test]
async fn reserved_names_and_case_twins_stay_out() {
    for name in [".git", ".GIT", ".Git.", ".git ", ".git::$INDEX_ALLOCATION", "git~1", "GIT~12", ".g\u{200c}it"] {
        assert!(is_reserved_name(name), "{name:?}");
    }
    for name in [".github", ".gitignore", "git~", "git~a", "a.git", "git"] {
        assert!(!is_reserved_name(name), "{name:?}");
    }
    let twins = case_twins(&["A.txt", "a.txt", "b.txt", "Dir", "dir/x.txt", "e/f.txt"]);
    assert_eq!(twins.into_iter().collect::<Vec<_>>(), vec!["A.txt", "Dir", "a.txt"]);

    let (user, _data, area) = setup("l3-reserved");
    put(&user, "sub/.GIT/config", b"[core]\n\thooksPath = /tmp\n");
    // In its own folder: next to `.GIT`, Windows would resolve `git~1` to `.GIT`'s short name.
    put(&user, "other/git~1/x.txt", b"x");
    put(&user, "ok.txt", b"ok");
    let before = snapshot(&user, true);
    let outcome = import_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    assert_eq!(
        outcome.skipped,
        vec![
            Skipped { rel: "other/git~1/x.txt".into(), reason: RESERVED.into() },
            Skipped { rel: "sub/.GIT/config".into(), reason: RESERVED.into() }
        ]
    );
    assert_eq!(tracked(&area.mirror()), vec!["ok.txt"]);
    assert_eq!(snapshot(&user, true), before);
}

// L3 (Linux, macOS): the executable bit reaches the mirror (mode 100755).
#[cfg(unix)]
#[tokio::test]
async fn executable_files_keep_their_mode() {
    use std::os::unix::fs::PermissionsExt;
    let (user, _data, area) = setup("l3-exec");
    let run = put(&user, "run.sh", b"#!/bin/sh\n");
    fs::set_permissions(&run, fs::Permissions::from_mode(0o755)).unwrap();
    put(&user, "plain.txt", b"p");
    import_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    let modes = git_text(&area.mirror(), &["ls-files", "-s"]);
    assert!(modes.contains("100755") && modes.lines().any(|l| l.starts_with("100755") && l.ends_with("run.sh")), "{modes}");
    assert!(modes.lines().any(|l| l.starts_with("100644") && l.ends_with("plain.txt")), "{modes}");
    assert_eq!(fs::metadata(area.base()).unwrap().permissions().mode() & 0o777, 0o700);
}

// L3: progress comes in phases: scanning and copying every 1,000 files and at the end, then recording.
#[tokio::test]
async fn progress_reports_every_phase() {
    let (user, _data, area) = setup("l3-progress");
    for i in 0..1001 {
        put(&user, &format!("d{}/f{i:04}.txt", i % 4), b"y");
    }
    let mut events = Vec::new();
    import(&area, &ScanOptions::v1(), &Native, None, &AtomicBool::new(false), &mut |phase, files, bytes| {
        events.push((phase, files, bytes))
    })
    .await
    .unwrap();
    assert_eq!(
        events,
        vec![
            (Phase::Scanning, 1000, 1000),
            (Phase::Scanning, 1001, 1001),
            (Phase::Copying, 0, 0),
            (Phase::Copying, 1000, 1000),
            (Phase::Copying, 1001, 1001),
            (Phase::Recording, 1001, 1001),
        ]
    );
}

// L3: this file writes only through `Area` (between its two markers) and starts no program but git
// through `worktree::git_with_env`.
#[test]
fn the_mirror_writes_only_through_its_area_and_starts_only_git() {
    const WRITES: [&str; 18] = [
        "fs::write",
        "File::create",
        "OpenOptions",
        "File::options",
        "remove_file",
        "remove_dir",
        "rename(",
        "create_dir",
        "set_permissions",
        "set_modified",
        "set_times",
        "hard_link",
        "fs::copy",
        "set_len",
        "symlink(",
        "symlink_file",
        "symlink_dir",
        "write_all",
    ];
    const PROCESSES: [&str; 5] = ["Command", "process::", "Spec::", "spawn(", "git_run::"];
    let source = include_str!("mirror.rs");
    let code: Vec<&str> = source.lines().filter(|l| !l.trim_start().starts_with("//")).collect();
    let all = source.lines().collect::<Vec<_>>();
    let begin = all.iter().position(|l| l.contains("// --- Area: every write of this module is below this line ---")).unwrap();
    let end = all.iter().position(|l| l.contains("// --- end of Area: no write below this line ---")).unwrap();
    assert!(begin < end);
    let outside: String = all
        .iter()
        .enumerate()
        .filter(|(i, l)| (*i < begin || *i > end) && !l.trim_start().starts_with("//"))
        .map(|(_, l)| *l)
        .collect::<Vec<_>>()
        .join("\n");
    let found: Vec<&str> = WRITES.iter().copied().filter(|w| outside.contains(w)).collect();
    assert!(found.is_empty(), "writes outside Area: {found:?}");
    let code = code.join("\n");
    let started: Vec<&str> = PROCESSES.iter().copied().filter(|p| code.contains(p)).collect();
    assert!(started.is_empty(), "mirror.rs may start git only through worktree::git_with_env: {started:?}");
    assert_eq!(code.matches("worktree::git").count(), 1);
    assert_eq!(code.matches("worktree::git_with_env(").count(), 1);
    // Every write method of Area checks its path first.
    let area_code = all[begin..end].join("\n");
    for method in [
        "fn make_dir",
        "fn put",
        "fn create",
        "fn fill",
        "fn place",
        "fn delete",
        "fn unlink",
        "fn discard",
        "fn drop_staging",
        "fn move_into_place",
        "fn move_out",
    ] {
        let at = area_code.find(method).unwrap_or_else(|| panic!("{method} missing"));
        let body = &area_code[at..];
        let first_line_after_brace = body.split_once('{').unwrap().1.trim_start();
        assert!(first_line_after_brace.starts_with("self.check("), "{method} does not check its path first");
    }
}

// L3 measurement (ruling L0): 2,000 files of 2 GiB in all, incompressible. Prints how long the copy,
// `git add` + commit and `git worktree add` take; asserts no time. Run on its own:
// `cargo test --locked -j 8 -p agentflagship-kernel --bins local::mirror::tests::measure_two_thousand_files_of_two_gib -- --exact --ignored --nocapture`
#[tokio::test]
#[ignore = "measurement only (about 8 GiB of temporary disk); run on its own with --ignored"]
async fn measure_two_thousand_files_of_two_gib() {
    let (user, data, area) = setup("l3-measure");
    let each = 2 * GIB / 2000;
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut buf = vec![0u8; each as usize];
    for i in 0..2000u64 {
        for chunk in buf.chunks_mut(8) {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            chunk.copy_from_slice(&state.to_le_bytes()[..chunk.len()]);
        }
        let len = if i == 1999 { 2 * GIB - each * 1999 } else { each };
        buf.resize(len as usize, 7);
        put(&user, &format!("d{}/f{i:04}.bin", i % 10), &buf);
    }
    let mut options = ScanOptions::v1();
    options.thresholds = Thresholds { direct_files: 20_000, direct_bytes: 4 * GIB, confirm_files: 20_000, confirm_bytes: 4 * GIB };
    let mut marks: Vec<(Phase, std::time::Instant)> = Vec::new();
    let started = std::time::Instant::now();
    let outcome = import(&area, &options, &Native, None, &AtomicBool::new(false), &mut |phase, _, _| {
        if marks.last().map(|m| m.0) != Some(phase) {
            marks.push((phase, std::time::Instant::now()));
        }
    })
    .await
    .unwrap();
    let finished = std::time::Instant::now();
    assert_eq!((outcome.copied, outcome.copied_bytes), (2000, 2 * GIB));
    let at = |p: Phase| marks.iter().find(|m| m.0 == p).unwrap().1;
    let wt = data.join("wt");
    let t = std::time::Instant::now();
    git_raw(&area.mirror(), &["worktree", "add", "-q", "-b", "measure", wt.to_str().unwrap()], &[]);
    let worktree_ms = t.elapsed().as_millis();
    println!(
        "L3-MEASURE files=2000 bytes={} scan_ms={} copy_ms={} add_commit_rename_ms={} worktree_add_ms={} total_import_ms={}",
        2 * GIB,
        (at(Phase::Copying) - started).as_millis(),
        (at(Phase::Recording) - at(Phase::Copying)).as_millis(),
        (finished - at(Phase::Recording)).as_millis(),
        worktree_ms,
        (finished - started).as_millis()
    );
}

// L3-R: git can leave a file out without an error (a path too long for it, a file gone from the work
// tree before `git add`); the check after the import's commit fails it and nothing is left behind.
#[tokio::test]
async fn a_file_git_did_not_record_fails_the_import() {
    let (user, _data, area) = setup("l3r-unrecorded");
    put(&user, "a.txt", b"a");
    put(&user, "b.txt", b"b");
    let before = snapshot(&user, true);
    let base = area.base().to_path_buf();
    let fake = Fake {
        after: Some(Box::new(move |rel, _| {
            if rel == "b.txt" {
                let staging = fs::read_dir(&base)?.flatten().find(|e| e.file_name().to_string_lossy().starts_with(STAGING_PREFIX)).unwrap();
                fs::remove_file(staging.path().join("b.txt"))?;
            }
            Ok(())
        })),
        ..Fake::default()
    };
    let result = import_plain(&area, &ScanOptions::v1(), &fake).await;
    assert!(matches!(&result, Err(MirrorError::Unclean(e)) if e.contains("b.txt")), "{result:?}");
    assert!(names(area.base()).is_empty(), "left behind: {:?}", names(area.base()));
    assert_eq!(snapshot(&user, true), before);
}

// L3-R: a sync whose check fails after its commit puts `main` back at the commit it had (not at the
// new one), with the old content.
#[tokio::test]
async fn a_sync_that_fails_after_its_commit_goes_back_to_the_commit_before() {
    let (user, _data, area) = setup("l3r-aftercommit");
    put(&user, "a.txt", b"a");
    put(&user, "b.txt", b"b");
    let first = import_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    let mirror = area.mirror();
    let b = put(&user, "b.txt", b"b changed");
    fs::File::options().write(true).open(&b).unwrap().set_modified(SystemTime::now() + Duration::from_secs(5)).unwrap();
    let before = snapshot(&user, true);
    let in_mirror = mirror.clone();
    let fake = Fake {
        after: Some(Box::new(move |rel, _| if rel == "b.txt" { fs::remove_file(in_mirror.join("b.txt")) } else { Ok(()) })),
        ..Fake::default()
    };
    let result = sync_plain(&area, &ScanOptions::v1(), &fake).await;
    assert!(matches!(&result, Err(MirrorError::Unclean(e)) if e.contains("b.txt")), "{result:?}");
    assert_eq!(git_text(&mirror, &["rev-parse", "HEAD"]), first.head, "main was left at the failed commit");
    assert_eq!(git_text(&mirror, &["status", "--porcelain", "--untracked-files=all", "--ignored"]), "");
    assert_eq!(fs::read(mirror.join("b.txt")).unwrap(), b"b");
    assert_eq!(snapshot(&user, true), before);
}

// L3-R: a file that is gone (or whose details cannot be read) when it is copied is listed; the rest
// is imported.
#[tokio::test]
async fn a_file_gone_at_copy_time_is_listed() {
    let (user, _data, area) = setup("l3r-gone");
    put(&user, "a.txt", b"a");
    put(&user, "gone.txt", b"g");
    let before = snapshot(&user, true);
    let fake = Fake { gone_at_copy: vec!["gone.txt"], ..Fake::default() };
    let outcome = import_plain(&area, &ScanOptions::v1(), &fake).await.unwrap();
    assert_eq!(outcome.skipped, vec![Skipped { rel: "gone.txt".into(), reason: GONE.into() }]);
    assert_eq!(tracked(&area.mirror()), vec!["a.txt".to_string()]);
    assert_eq!(snapshot(&user, true), before);
}

// L3-R: the mirror's .git renamed, emptied or missing HEAD, in a data folder that is itself a Git
// repository with uncommitted edits: sync refuses and touches neither that repository nor the mirror.
#[tokio::test]
async fn a_broken_mirror_git_never_lets_sync_reach_the_repository_around_it() {
    for case in ["renamed", "empty", "no-head"] {
        let (user, data, area) = setup(&format!("l3r-broken-{case}"));
        put(&user, "a.txt", b"a");
        git_raw(&data, &["init", "-q"], &[]);
        put(&data, "dotfile", b"committed");
        git_raw(&data, &["add", "dotfile"], &[]);
        git_raw(
            &data,
            &["-c", "user.name=T", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false", "commit", "-qm", "dot"],
            &[],
        );
        put(&data, "dotfile", b"edited, not committed");
        put(&data, "untracked-outer.txt", b"outer untracked");
        let outer_head = git_text(&data, &["rev-parse", "HEAD"]);
        let outer_index = fs::read(data.join(".git").join("index")).unwrap();
        import_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
        let mirror = area.mirror();
        match case {
            "renamed" => fs::rename(mirror.join(".git"), mirror.join(".git.bak")).unwrap(),
            "empty" => {
                fs::remove_dir_all(mirror.join(".git")).unwrap();
                fs::create_dir(mirror.join(".git")).unwrap();
            }
            _ => fs::remove_file(mirror.join(".git").join("HEAD")).unwrap(),
        }
        put(&mirror, "stray.txt", b"x");
        put(&user, "a.txt", b"changed");
        let before = snapshot(&user, true);
        let result = sync_plain(&area, &ScanOptions::v1(), &Native).await;
        assert!(matches!(result, Err(MirrorError::NotImported) | Err(MirrorError::Git(_))), "{case}: {result:?}");
        assert_eq!(fs::read(data.join("dotfile")).unwrap(), b"edited, not committed", "{case}: the outer work tree was reset");
        assert!(data.join("untracked-outer.txt").exists(), "{case}: the outer repository was cleaned");
        assert_eq!(git_text(&data, &["rev-parse", "HEAD"]), outer_head, "{case}: the outer HEAD moved");
        assert_eq!(fs::read(data.join(".git").join("index")).unwrap(), outer_index, "{case}: the outer index changed");
        assert!(mirror.join("stray.txt").exists(), "{case}: clean ran");
        assert_eq!(snapshot(&user, true), before, "{case}");
    }
}

// How long an import, a sync and a look at the copy may wait for git: the user waits as long. Longer is a decision.
#[tokio::test(flavor = "multi_thread")]
async fn the_time_git_is_given_on_the_copy() {
    use crate::process::pretend::{End, in_dir, pretend};
    let (user, _data, area) = setup("time-limits");
    put(&user, "a.txt", b"a");
    area.prepare().unwrap();
    type Limits = Vec<(String, Option<Duration>)>;
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Limits::new()));
    let (here, list) = (in_dir(&area.base, &[]), seen.clone());
    // Answers for nothing: it only looks at what is started.
    let _watch = pretend(End::TimedOut, move |s| {
        if here(s) {
            let known = ["init", "config", "rev-parse", "add", "commit", "status", "ls-files", "diff", "cat-file"];
            let name = s.args.iter().find(|a| known.contains(&a.as_str())).cloned().unwrap_or_else(|| s.args.join(" "));
            list.lock().unwrap().push((name, s.time_limit));
        }
        false
    });
    let check = |work: &str, long: u64, some: &[&str]| {
        let seen = std::mem::take(&mut *seen.lock().unwrap());
        for name in some {
            assert!(seen.iter().any(|(n, _)| n == name), "{work}: no {name} in {seen:?}");
        }
        for (name, limit) in seen {
            let want = if ["init", "config", "rev-parse"].contains(&name.as_str()) { 60 } else { long };
            assert_eq!(limit, Some(Duration::from_secs(want)), "{work}: git {name}");
        }
    };
    import_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    check("import", 30 * 60, &["init", "config", "add", "commit", "status"]);
    let from = head(&area.mirror()).await.unwrap();
    put(&user, "a.txt", b"second");
    sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    check("sync", 5 * 60, &["add", "commit", "status"]);
    let to = head(&area.mirror()).await.unwrap();
    let blobs = out::changes(&area.mirror(), &from, &to).await.unwrap().into_iter().filter_map(|c| c.after.map(|(_, b)| b)).collect();
    out::export(&area, &blobs).await.unwrap();
    check("read", 5 * 60, &["diff", "cat-file"]);
}

fn copy_tmps_in(mirror: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(mirror.join(".git"))
        .unwrap()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            is_copy_tmp_name(&name).then_some(name)
        })
        .collect();
    names.sort();
    names
}

// TMPN: placing two files in one round must never truncate the first through a hard-linked
// legacy `.git/agentoffice-copy.tmp`.
#[tokio::test]
async fn sync_placing_two_files_never_truncates_the_first_through_legacy_tmp() {
    let (user, _data, area) = setup("tmpn-two-files");
    put(&user, "init.txt", b"init");
    import_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();

    put(&user, "a.txt", b"first-file-content");
    put(&user, "b.txt", b"second-file-content");
    let mirror = area.mirror();
    let mirror_cb = mirror.clone();
    let fake = Fake {
        after: Some(Box::new(move |rel, n| {
            if n == 1 {
                fs::hard_link(mirror_cb.join(rel), mirror_cb.join(".git").join("agentoffice-copy.tmp"))?;
            }
            Ok(())
        })),
        ..Fake::default()
    };

    let outcome = sync_plain(&area, &ScanOptions::v1(), &fake).await.unwrap();
    assert!(outcome.committed);
    assert_eq!(fs::read(mirror.join("a.txt")).unwrap(), b"first-file-content", "first placed file must not be truncated by the second");
    assert_eq!(fs::read(mirror.join("b.txt")).unwrap(), b"second-file-content");
    assert_eq!(tracked(&mirror), vec!["a.txt".to_string(), "b.txt".to_string(), "init.txt".to_string()]);
    assert_eq!(git_text(&mirror, &["status", "--porcelain", "--untracked-files=all", "--ignored"]), "");
    assert_eq!(copy_tmps_in(&mirror), vec!["agentoffice-copy.tmp".to_string()]);
}

// TMPN: restore cleans up both legacy fixed and unique `.git/agentoffice-copy*.tmp` leftovers.
#[tokio::test]
async fn restore_cleans_up_legacy_and_unique_copy_tmps() {
    let (user, _data, area) = setup("tmpn-restore-tmps");
    put(&user, "a.txt", b"v1");
    import_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    let mirror = area.mirror();
    fs::write(mirror.join(".git/agentoffice-copy.tmp"), b"legacy").unwrap();
    fs::write(mirror.join(".git/agentoffice-copy.4242-0-0123456789ab.tmp"), b"unique").unwrap();
    fs::write(mirror.join(".git/agentoffice-copy.other.tmp"), b"keep").unwrap();
    put(&mirror, "a.txt", b"dirty");

    sync_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    assert!(copy_tmps_in(&mirror).is_empty());
    assert!(mirror.join(".git/agentoffice-copy.other.tmp").exists(), "unrelated .tmp must not be removed");
}

/// AM10: `aside::differing`, `mirror::status`, and `mirror::update`'s status check MUST each pass
/// `--no-optional-locks` so read-only status calls on the internal copy never create `index.lock`.
#[tokio::test]
async fn aside_differing_mirror_status_and_update_use_no_optional_locks() {
    let (user, _data, area) = setup("am10-no-optional-locks");
    put(&user, "a.txt", b"v1");
    import_plain(&area, &ScanOptions::v1(), &Native).await.unwrap();
    let mirror = area.mirror();

    // 1. `aside::differing`
    let (diff_res, diff_cmds) = worktree::started::during(aside::differing(&mirror)).await;
    assert!(diff_res.unwrap().is_empty());
    let diff_statuses: Vec<_> = diff_cmds.iter().filter(|(_, args)| args.iter().any(|a| a == "status")).collect();
    assert_eq!(diff_statuses.len(), 1, "aside::differing must run one git status: {diff_cmds:?}");
    assert!(
        diff_statuses[0].1.iter().any(|a| a == "--no-optional-locks"),
        "aside::differing must pass --no-optional-locks: {:?}",
        diff_statuses[0].1
    );

    // 2. `mirror::status`
    let (status_res, status_cmds) = worktree::started::during(status(&mirror, SMALL_GIT_LIMIT)).await;
    assert!(status_res.unwrap().is_empty());
    let mirror_statuses: Vec<_> = status_cmds.iter().filter(|(_, args)| args.iter().any(|a| a == "status")).collect();
    assert_eq!(mirror_statuses.len(), 1, "mirror::status must run one git status: {status_cmds:?}");
    assert!(
        mirror_statuses[0].1.iter().any(|a| a == "--no-optional-locks"),
        "mirror::status must pass --no-optional-locks: {:?}",
        mirror_statuses[0].1
    );

    // 3. `mirror::update` (exercised via `sync_plain` after a file edit): check both the
    //    `update`-specific `status --porcelain=v1 -z` (without `--untracked-files=all`) and every
    //    other `status` run during sync.
    put(&user, "a.txt", b"v2");
    let (sync_res, sync_cmds) = worktree::started::during(sync_plain(&area, &ScanOptions::v1(), &Native)).await;
    assert!(sync_res.unwrap().committed);
    let sync_statuses: Vec<_> = sync_cmds.iter().filter(|(_, args)| args.iter().any(|a| a == "status")).collect();
    assert!(
        sync_statuses.iter().any(|(_, args)| !args.iter().any(|a| a.starts_with("--untracked-files"))),
        "mirror::update must run its own status check: {sync_statuses:?}"
    );
    for (_, args) in &sync_statuses {
        assert!(args.iter().any(|a| a == "--no-optional-locks"), "every mirror git status must pass --no-optional-locks: {args:?}");
    }
}
