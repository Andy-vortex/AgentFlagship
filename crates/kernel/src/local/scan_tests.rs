use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::SystemTime;

use sha2::{Digest, Sha256};

use super::*;
use crate::util;

fn folder(label: &str) -> util::TestDir {
    util::test_dir(label)
}

fn put(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    path
}

fn run(root: &Path, options: &ScanOptions<'_>) -> Result<ScanReport, ScanError> {
    scan(root, options, &Native, &AtomicBool::new(false), &mut |_, _| {})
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

#[cfg(windows)]
fn link_dir(link: &Path, target: &Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J", link.file_name().unwrap().to_str().unwrap(), target.to_str().unwrap()])
        .current_dir(link.parent().unwrap())
        .stdin(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .unwrap();
    assert!(out.status.success(), "mklink /J failed: {}", String::from_utf8_lossy(&out.stderr));
}

#[cfg(not(windows))]
fn link_dir(link: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

// L2: both dimensions, every boundary value of the v1 limits.
#[test]
fn tiers_at_every_boundary() {
    let t = Thresholds::V1;
    assert_eq!((t.direct_files, t.direct_bytes, t.confirm_files, t.confirm_bytes), (10_000, 1_073_741_824, 20_000, 2_147_483_648));
    let cases = [
        (0, 0, Tier::Direct),
        (10_000, 1_073_741_824, Tier::Direct),
        (10_001, 0, Tier::NeedsConfirmation),
        (0, 1_073_741_825, Tier::NeedsConfirmation),
        (20_000, 2_147_483_648, Tier::NeedsConfirmation),
        (20_001, 0, Tier::Refused),
        (0, 2_147_483_649, Tier::Refused),
        (10_000, 2_147_483_649, Tier::Refused),
        (20_001, 1_073_741_824, Tier::Refused),
        (10_001, 1_073_741_825, Tier::NeedsConfirmation),
    ];
    for (files, bytes, expected) in cases {
        assert_eq!(tier(&t, files, bytes), expected, "{files} files, {bytes} bytes");
    }
}

// L2: 2,000 files of 2 GiB in all: the bytes alone decide; one byte more is refused. Sizes are set
// with set_len, so nothing is written (sparse on Linux and macOS).
#[test]
fn two_thousand_files_of_two_gib_need_confirmation_and_one_byte_more_is_refused() {
    let root = folder("local-scan-2g");
    let paths: Vec<PathBuf> = (0..2000u64).map(|i| root.join(format!("d{}", i % 10)).join(format!("f{i:04}.bin"))).collect();
    let size_all = |total: u64| {
        let each = total / 2000;
        for (i, path) in paths.iter().enumerate() {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let file = fs::OpenOptions::new().write(true).create(true).truncate(false).open(path).unwrap();
            file.set_len(if i == 1999 { total - each * 1999 } else { each }).unwrap();
        }
    };
    let grow_last = || {
        let file = fs::OpenOptions::new().write(true).open(&paths[1999]).unwrap();
        let len = file.metadata().unwrap().len();
        file.set_len(len + 1).unwrap();
    };
    let check = |bytes: u64, expected: Tier| {
        let before = snapshot(&root, false);
        let mut calls = Vec::new();
        let report = scan(&root, &ScanOptions::v1(), &Native, &AtomicBool::new(false), &mut |f, b| calls.push((f, b))).unwrap();
        assert_eq!((report.total_files, report.total_bytes, report.tier), (2000, bytes, expected));
        assert_eq!(calls.iter().map(|c| c.0).collect::<Vec<_>>(), vec![1000, 2000, 2000]);
        assert_eq!(calls.last().unwrap().1, bytes);
        assert_eq!(report.largest_dirs.len(), 10);
        assert_eq!(report.largest_dirs.iter().map(|d| d.files).sum::<u64>(), 2000);
        assert_eq!(snapshot(&root, false), before, "the scan changed the folder");
    };
    size_all(GIB);
    check(GIB, Tier::Direct);
    grow_last();
    check(GIB + 1, Tier::NeedsConfirmation);
    size_all(2 * GIB);
    check(2 * GIB, Tier::NeedsConfirmation);
    grow_last();
    check(2 * GIB + 1, Tier::Refused);
}

// L2: the long-path warning boundary, a stop after N files and a cancelled walk.
#[test]
fn long_path_boundary_stop_and_cancel() {
    let root = folder("local-scan-misc");
    put(&root, &"p".repeat(59), b"a");
    put(&root, &"q".repeat(60), b"b");
    put(&root, "x/.git", b"gitdir: elsewhere");
    put(&root, "x/y.txt", b"y");
    let before = snapshot(&root, true);
    let mut options = ScanOptions::v1();
    options.path_prefix_units = 200;
    let report = run(&root, &options).unwrap();
    assert_eq!(report.long_paths, vec!["q".repeat(60)]);
    assert_eq!(report.nested_repos, vec!["x".to_string()]);
    options.stop_after_files = 2;
    let stopped = run(&root, &options).unwrap();
    assert!(stopped.truncated);
    assert_eq!((stopped.total_files, stopped.tier), (2, Tier::Refused));
    assert!(matches!(scan(&root, &options, &Native, &AtomicBool::new(true), &mut |_, _| {}), Err(ScanError::Cancelled)));
    assert_eq!(snapshot(&root, true), before);
}

// L2: a name that is not valid Unicode is listed and left out (Windows: a lone surrogate; Linux: 0xFF).
#[cfg(any(windows, target_os = "linux"))]
#[test]
fn a_name_that_is_not_unicode_is_listed() {
    let root = folder("local-scan-name");
    #[cfg(windows)]
    let name = {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[0x61, 0xD800, 0x62])
    };
    #[cfg(target_os = "linux")]
    let name = {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::OsStr::from_bytes(b"a\xffb").to_os_string()
    };
    fs::write(root.join(&name), b"z").unwrap();
    put(&root, "ok.txt", b"o");
    let before = snapshot(&root, true);
    let report = run(&root, &ScanOptions::v1()).unwrap();
    assert_eq!(report.unsupported_names, vec![name.to_string_lossy().into_owned()]);
    assert_eq!(report.total_files, 1);
    assert_eq!(snapshot(&root, true), before);
}

// L2: a rich folder is scanned and not one entry changes (content hash, size, time, read-only flag, link target).
#[test]
fn a_scan_changes_nothing_in_the_folder_and_sorts_every_kind() {
    let root = folder("local-scan-rich");
    put(&root, "src/main.rs", b"fn main() {}\n");
    put(&root, "src/中文 名.txt", "你好".as_bytes());
    put(&root, ".hidden", b"h");
    put(&root, "node_modules/a/index.js", b"x");
    put(&root, ".env", b"SECRET=1");
    put(&root, "config/credentials.json", b"{}");
    put(&root, "vendor/lib/.git/HEAD", b"ref: refs/heads/main\n");
    put(&root, "vendor/lib/code.c", b"int x;");
    put(&root, ".gitignore", b"*.log\n!keep.log\n");
    put(&root, "a.log", b"log");
    put(&root, "keep.log", b"keep");
    put(&root, "big.bin", &[0u8; 2048]);
    let ro = put(&root, "docs/readonly.txt", b"ro");
    let mut perms = fs::metadata(&ro).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&ro, perms).unwrap();
    let outside = folder("local-scan-rich-outside");
    put(&outside, "far.txt", b"far");
    link_dir(&root.join("linked"), &outside);
    #[cfg(windows)]
    {
        use std::io::Write;
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        let mut f =
            fs::OpenOptions::new().write(true).create_new(true).attributes(FILE_ATTRIBUTE_HIDDEN).open(root.join("winhidden.txt")).unwrap();
        f.write_all(b"w").unwrap();
    }
    let long_rel = format!("{}/{}/{}/{}/x.txt", "a".repeat(80), "b".repeat(80), "c".repeat(80), "d".repeat(80));
    put(&root, &long_rel, b"long");

    let before = snapshot(&root, true);
    let mut options = ScanOptions::v1();
    options.single_file_bytes = 1024;
    let user = vec!["!.env".to_string()];
    let report = run(&root, &options).unwrap();
    assert_eq!(snapshot(&root, true), before, "the scan changed the folder");

    let rels: Vec<&str> = report.files.iter().map(|e| e.rel.as_str()).collect();
    assert!(rels.contains(&".hidden"));
    assert!(rels.contains(&"src/中文 名.txt"));
    assert!(rels.contains(&"keep.log") && !rels.contains(&"a.log"));
    assert!(rels.contains(&"vendor/lib/code.c"));
    assert!(rels.contains(&long_rel.as_str()));
    assert!(!rels.iter().any(|r| r.starts_with("node_modules") || r.starts_with("linked") || r.contains(".git/")));
    #[cfg(windows)]
    assert!(rels.contains(&"winhidden.txt"));
    assert_eq!(report.sensitive, vec![".env".to_string(), "config/credentials.json".to_string()]);
    assert_eq!(report.links, vec!["linked".to_string()]);
    assert_eq!(report.nested_repos, vec!["vendor/lib".to_string()]);
    assert_eq!(report.too_large, vec![DirSize { rel: "big.bin".into(), files: 1, bytes: 2048 }]);
    assert_eq!(report.read_only, vec!["docs/readonly.txt".to_string()]);
    assert_eq!(report.long_paths, vec![long_rel.clone()]);

    options.user_rules = &user;
    let again = run(&root, &options).unwrap();
    assert!(again.files.iter().any(|e| e.rel == ".env"));
    assert_eq!(snapshot(&root, true), before);

    #[cfg(windows)]
    fs::remove_dir(root.join("linked")).unwrap();
    #[cfg(not(windows))]
    fs::remove_file(root.join("linked")).unwrap();
}

// L2: a file another program holds without sharing is listed as in use, not opened, nothing changes.
#[cfg(windows)]
#[test]
fn a_file_held_by_another_program_is_listed_as_in_use() {
    use std::os::windows::fs::OpenOptionsExt;
    let root = folder("local-scan-busy");
    let busy = put(&root, "busy.xlsx", b"held");
    put(&root, "free.txt", b"free");
    let before = snapshot(&root, true);
    let held = fs::OpenOptions::new().read(true).share_mode(0).open(&busy).unwrap();
    let report = run(&root, &ScanOptions::v1()).unwrap();
    drop(held);
    assert_eq!(report.unreadable, vec![Skipped { rel: "busy.xlsx".into(), reason: "正被其他程序占用".into() }]);
    assert_eq!(report.files.len(), 1);
    assert_eq!(snapshot(&root, true), before);
}

struct Fake {
    cloud: Option<&'static str>,
    denied: Option<&'static str>,
    opened: RefCell<Vec<String>>,
}

impl Probe for Fake {
    fn attributes(&self, path: &Path, _meta: &Metadata) -> u32 {
        if self.cloud.is_some_and(|c| path.ends_with(c)) { 0x0040_0000 } else { 0 }
    }
    fn open(&self, path: &Path) -> io::Result<()> {
        if self.denied.is_some_and(|d| path.ends_with(d)) {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied"));
        }
        self.opened.borrow_mut().push(path.file_name().unwrap().to_string_lossy().into_owned());
        Native.open(path)
    }
}

// L2: files and folders without read permission are listed as unreadable and left out.
#[test]
fn files_and_folders_without_permission_are_listed() {
    let root = folder("local-scan-perm");
    put(&root, "locked.txt", b"secret");
    put(&root, "ok.txt", b"ok");
    let before = snapshot(&root, true);
    let fake = Fake { cloud: None, denied: Some("locked.txt"), opened: RefCell::new(Vec::new()) };
    let report = scan(&root, &ScanOptions::v1(), &fake, &AtomicBool::new(false), &mut |_, _| {}).unwrap();
    assert_eq!(report.unreadable, vec![Skipped { rel: "locked.txt".into(), reason: "没有读取权限".into() }]);
    assert_eq!(report.total_files, 1);
    assert_eq!(report.files.iter().map(|e| e.rel.as_str()).collect::<Vec<_>>(), vec!["ok.txt"]);
    assert_eq!(snapshot(&root, true), before);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let uroot = folder("local-scan-perm-unix");
        let f = put(&uroot, "no_read.txt", b"nr");
        let sub_file = put(&uroot, "no_enter/inside.txt", b"in");
        let sub_dir = sub_file.parent().unwrap().to_path_buf();
        put(&uroot, "ok.txt", b"ok");
        let before_u = snapshot(&uroot, true);
        fs::set_permissions(&f, fs::Permissions::from_mode(0o000)).unwrap();
        fs::set_permissions(&sub_dir, fs::Permissions::from_mode(0o000)).unwrap();
        let res = run(&uroot, &ScanOptions::v1());
        fs::set_permissions(&sub_dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o644)).unwrap();
        let ureport = res.unwrap();
        assert_eq!(
            ureport.unreadable,
            vec![
                Skipped { rel: "no_enter/".into(), reason: "没有读取权限".into() },
                Skipped { rel: "no_read.txt".into(), reason: "没有读取权限".into() },
            ]
        );
        assert_eq!(ureport.files.iter().map(|e| e.rel.as_str()).collect::<Vec<_>>(), vec!["ok.txt"]);
        assert_eq!(snapshot(&uroot, true), before_u);
    }
}

// L2: hard links are imported and listed on platforms that expose link count.
#[test]
fn hard_links_are_imported_and_listed_where_the_system_tells() {
    let root = folder("local-scan-hardlink");
    let a = put(&root, "a.txt", b"same");
    fs::hard_link(&a, root.join("b.txt")).unwrap();
    let before = snapshot(&root, true);
    let report = run(&root, &ScanOptions::v1()).unwrap();
    assert_eq!(report.total_files, 2);
    assert_eq!(report.files.iter().map(|e| e.rel.as_str()).collect::<Vec<_>>(), vec!["a.txt", "b.txt"]);
    #[cfg(unix)]
    assert_eq!(report.hard_links, vec!["a.txt".to_string(), "b.txt".to_string()]);
    #[cfg(windows)]
    assert!(report.hard_links.is_empty());
    assert_eq!(snapshot(&root, true), before);
}

// L2: a cloud-only file is listed and never opened.
#[test]
fn a_cloud_only_file_is_listed_and_never_opened() {
    let root = folder("local-scan-cloud");
    put(&root, "cloud.docx", b"c");
    put(&root, "here.txt", b"h");
    put(&root, ".photo.jpg.icloud", b"p");
    let before = snapshot(&root, true);
    let fake = Fake { cloud: Some("cloud.docx"), denied: None, opened: RefCell::new(Vec::new()) };
    let report = scan(&root, &ScanOptions::v1(), &fake, &AtomicBool::new(false), &mut |_, _| {}).unwrap();
    assert_eq!(report.cloud_only, vec![".photo.jpg.icloud".to_string(), "cloud.docx".to_string()]);
    assert_eq!(*fake.opened.borrow(), vec!["here.txt".to_string()]);
    assert_eq!(snapshot(&root, true), before);
}

// L2b: macOS SF_DATALESS is the only BSD flag that means "only in the cloud".
#[test]
fn only_the_dataless_flag_means_cloud_only() {
    assert_eq!(SF_DATALESS, 0x4000_0000);
    assert_ne!(bsd_cloud_bits(SF_DATALESS) & CLOUD_ATTRIBUTES, 0);
    assert_ne!(bsd_cloud_bits(SF_DATALESS | 0x8000) & CLOUD_ATTRIBUTES, 0);
    // UF_HIDDEN, SF_APPEND (same number as Windows RECALL_ON_OPEN), SF_ARCHIVED, UF_IMMUTABLE | UF_COMPRESSED.
    for other in [0x0000_8000u32, 0x0004_0000, 0x0001_0000, 0x0000_0022, 0] {
        assert_eq!(bsd_cloud_bits(other), 0, "flags {other:#x}");
    }
}

// L2b: a folder whose listing is only in the cloud is listed with a trailing slash and not entered.
#[test]
fn a_cloud_only_folder_is_listed_and_not_entered() {
    let root = folder("local-scan-cloud-dir");
    put(&root, "cloudy/in.txt", b"i");
    put(&root, "cloudy/deeper/more.txt", b"m");
    put(&root, "here.txt", b"h");
    let before = snapshot(&root, true);
    let fake = Fake { cloud: Some("cloudy"), denied: None, opened: RefCell::new(Vec::new()) };
    let report = scan(&root, &ScanOptions::v1(), &fake, &AtomicBool::new(false), &mut |_, _| {}).unwrap();
    assert_eq!(report.cloud_only, vec!["cloudy/".to_string()]);
    assert_eq!(report.files.iter().map(|e| e.rel.as_str()).collect::<Vec<_>>(), vec!["here.txt"]);
    assert_eq!(*fake.opened.borrow(), vec!["here.txt".to_string()]);
    assert!(report.largest_dirs.is_empty());
    assert_eq!(snapshot(&root, true), before);
}

// L2b: a .gitignore that is only in the cloud is not read; it is listed and its rules do not apply.
#[test]
fn a_cloud_only_gitignore_is_listed_and_not_read() {
    let root = folder("local-scan-cloud-gitignore");
    put(&root, ".gitignore", b"*.log\n");
    put(&root, "sub/.gitignore", b"*.txt\n");
    put(&root, "a.log", b"l");
    put(&root, "sub/b.txt", b"b");
    let before = snapshot(&root, true);
    let fake = Fake { cloud: Some(".gitignore"), denied: None, opened: RefCell::new(Vec::new()) };
    let report = scan(&root, &ScanOptions::v1(), &fake, &AtomicBool::new(false), &mut |_, _| {}).unwrap();
    assert_eq!(report.cloud_only, vec![".gitignore".to_string(), "sub/.gitignore".to_string()]);
    assert_eq!(report.files.iter().map(|e| e.rel.as_str()).collect::<Vec<_>>(), vec!["a.log", "sub/b.txt"]);
    assert_eq!(report.ignored, 0);
    assert_eq!(snapshot(&root, true), before);
}

// L2: a folder at or under a .git directory or file is refused with the marker path.
#[test]
fn a_git_folder_is_refused() {
    let root = folder("local-scan-git");
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::create_dir_all(root.join("sub")).unwrap();
    let expected = registry::normalize(&root).join(".git");
    let before = snapshot(&root, true);
    match run(&root, &ScanOptions::v1()) {
        Err(ScanError::GitRepository { marker }) => assert_eq!(marker, expected),
        other => panic!("expected GitRepository, got {other:?}"),
    }
    match run(&root.join("sub"), &ScanOptions::v1()) {
        Err(ScanError::GitRepository { marker }) => assert_eq!(marker, expected),
        other => panic!("expected GitRepository, got {other:?}"),
    }
    assert_eq!(snapshot(&root, true), before);

    let root_file = folder("local-scan-git-file");
    put(&root_file, ".git", b"gitdir: x");
    let expected_file = registry::normalize(&root_file).join(".git");
    let before_file = snapshot(&root_file, true);
    match run(&root_file, &ScanOptions::v1()) {
        Err(ScanError::GitRepository { marker }) => assert_eq!(marker, expected_file),
        other => panic!("expected GitRepository for .git file, got {other:?}"),
    }
    assert_eq!(snapshot(&root_file, true), before_file);
}

// L2: needs-confirmation imports only with the user's approval of a scan at least as large.
#[test]
fn only_the_users_approval_admits_a_large_folder() {
    let root = folder("local-scan-admit");
    put(&root, "f0", b"x");
    let mut options = ScanOptions::v1();
    options.thresholds = Thresholds { direct_files: 2, direct_bytes: GIB, confirm_files: 4, confirm_bytes: 2 * GIB };
    let before0 = snapshot(&root, true);
    let direct = run(&root, &options).unwrap();
    assert_eq!(direct.tier, Tier::Direct);
    assert!(UserApproval::from_user_answer(&direct, "h").is_none());
    assert_eq!(admit(&direct, None), Admission::Import);
    assert_eq!(snapshot(&root, true), before0);

    put(&root, "f1", b"x");
    put(&root, "f2", b"x");
    let before1 = snapshot(&root, true);
    let report = run(&root, &options).unwrap();
    assert_eq!(report.tier, Tier::NeedsConfirmation);
    assert_eq!(admit(&report, None), Admission::AskUser);
    assert!(UserApproval::from_user_answer(&report, " ").is_none());
    let yes = UserApproval::from_user_answer(&report, "h").unwrap();
    assert_eq!(admit(&report, Some(&yes)), Admission::Import);
    assert_eq!(snapshot(&root, true), before1);

    put(&root, "f2", b"xx");
    let before_b = snapshot(&root, true);
    let heavier = run(&root, &options).unwrap();
    assert_eq!((heavier.total_files, heavier.total_bytes, heavier.tier), (3, report.total_bytes + 1, Tier::NeedsConfirmation));
    assert_eq!(admit(&heavier, Some(&yes)), Admission::AskUser);
    assert_eq!(snapshot(&root, true), before_b);
    put(&root, "f2", b"x");

    put(&root, "f3", b"x");
    let before2 = snapshot(&root, true);
    let grown = run(&root, &options).unwrap();
    assert_eq!(grown.tier, Tier::NeedsConfirmation);
    assert_eq!(admit(&grown, Some(&yes)), Admission::AskUser);
    assert_eq!(snapshot(&root, true), before2);

    put(&root, "f4", b"x");
    let before3 = snapshot(&root, true);
    let refused = run(&root, &options).unwrap();
    assert_eq!(admit(&refused, Some(&yes)), Admission::Refuse);
    assert!(UserApproval::from_user_answer(&refused, "h").is_none());
    assert_eq!(snapshot(&root, true), before3);
}

fn sources() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut out = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let rel = path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
                out.push((rel, fs::read_to_string(&path).unwrap()));
            }
        }
    }
    out
}

// L2: no member, position, orchestrator or tool code can say yes for the user.
#[test]
fn only_the_user_route_builds_an_approval() {
    const ALLOWED: [&str; 5] =
        ["local/scan.rs", "local/scan_tests.rs", "local/routes.rs", "local/routes_tests.rs", "local/mirror_tests.rs"];
    let files = sources();
    assert!(files.len() > 100, "the source walk found only {} files", files.len());
    let offenders: Vec<&str> = files
        .iter()
        .filter(|(rel, text)| !ALLOWED.contains(&rel.as_str()) && text.contains("from_user_answer"))
        .map(|(rel, _)| rel.as_str())
        .collect();
    assert!(offenders.is_empty(), "only the user's route may build an approval: {offenders:?}");
}

// L2: the scanner's own code has no call that creates, changes, moves or deletes anything.
#[test]
fn the_scanner_has_no_write_call() {
    const BANNED: [&str; 26] = [
        "fs::write",
        "File::create",
        "OpenOptions",
        "remove_file",
        "remove_dir",
        "rename",
        "create_dir",
        "set_permissions",
        "set_len",
        "fs::hard_link",
        "fs::symlink(",
        "symlink_file",
        "symlink_dir",
        "fs::copy",
        "set_modified",
        "set_times",
        "Command::new",
        "write_all",
        "File::options",
        ".write(",
        ".append(",
        ".create(",
        ".truncate(true)",
        "Command",
        "process::",
        "set_readonly",
    ];
    let code: String = include_str!("scan.rs").lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
    let found: Vec<&str> = BANNED.iter().copied().filter(|b| code.contains(b)).collect();
    assert!(found.is_empty(), "scan.rs must stay read only: {found:?}");
}

// L2: locked rules, then the user's rules, then sensitive names, then .gitignore (deepest first), then the defaults.
#[test]
fn rules_apply_in_order() {
    let root = folder("local-scan-rules");
    put(&root, ".gitignore", b"!dist/\n!src/gen/\n!.env\n");
    put(&root, "dist/a.js", b"d");
    put(&root, "src/gen/g.rs", b"g");
    put(&root, ".env", b"E");
    put(&root, ".agentoffice-1.tmp", b"t");
    put(&root, "sub/.git/HEAD", b"h");
    put(&root, "sub/.gitignore", b"*.txt\n");
    put(&root, "sub/a.txt", b"a");
    put(&root, "a.txt", b"a");
    put(&root, "sub/deep/.gitignore", b"!keep.txt\n");
    put(&root, "sub/deep/keep.txt", b"k");
    put(&root, "node_modules/x.js", b"x");
    put(&root, "Pods/p", b"p");
    put(&root, "System Volume Information/s", b"s");
    put(&root, "$RECYCLE.BIN/r", b"r");
    put(&root, "~$doc.docx", b"o");
    put(&root, ".~lock.a.odt#", b"l");
    let before = snapshot(&root, true);
    let user = vec!["src/gen/".to_string(), "!.agentoffice-1.tmp".to_string(), "!.git".to_string()];
    let mut options = ScanOptions::v1();
    options.user_rules = &user;
    let r = run(&root, &options).unwrap();
    let rels: Vec<&str> = r.files.iter().map(|e| e.rel.as_str()).collect();
    assert!(rels.contains(&"dist/a.js") && !rels.contains(&"src/gen/g.rs") && !rels.contains(&".agentoffice-1.tmp"));
    assert!(rels.contains(&"a.txt") && !rels.contains(&"sub/a.txt") && rels.contains(&"sub/deep/keep.txt"));
    assert_eq!(r.sensitive, vec![".env".to_string()]);
    assert!(!rels.iter().any(|r| r.starts_with("sub/.git/")
        || r.starts_with("node_modules")
        || r.starts_with("Pods")
        || r.starts_with("System")
        || r.starts_with("$")
        || r.starts_with("~$")
        || r.starts_with(".~lock")));

    let allow_env = vec!["!.env".to_string()];
    options.user_rules = &allow_env;
    let with_env = run(&root, &options).unwrap();
    assert!(with_env.files.iter().any(|e| e.rel == ".env"));
    assert!(with_env.sensitive.is_empty());

    let bad = vec!["[z-a]".to_string()];
    options.user_rules = &bad;
    assert!(matches!(run(&root, &options), Err(ScanError::BadRule(_))), "{:?}", run(&root, &options).map(|r| r.total_files));

    let nm = vec!["node_modules/".to_string()];
    let mut o2 = ScanOptions::v1();
    o2.disabled_rules = &nm;
    assert!(run(&root, &o2).unwrap().files.iter().any(|e| e.rel == "node_modules/x.js"));

    let git = vec![".git".to_string()];
    o2.disabled_rules = &git;
    assert!(matches!(run(&root, &o2), Err(ScanError::LockedRule(_))));

    let nope = vec!["nope/".to_string()];
    o2.disabled_rules = &nope;
    assert!(matches!(run(&root, &o2), Err(ScanError::UnknownRule(_))));

    let mut o3 = ScanOptions::v1();
    o3.single_file_bytes = 200 * MIB + 1;
    assert!(matches!(run(&root, &o3), Err(ScanError::FileLimitTooHigh)));
    assert_eq!(snapshot(&root, true), before);
}

// L2: the default ignore list matches design 4.4 and every rule ignores a matching sample.
#[test]
fn the_default_list_matches_the_design() {
    const EXPECTED: &[&str] = &[
        ".git",
        ".svn/",
        ".hg/",
        "node_modules/",
        "bower_components/",
        ".venv/",
        "venv/",
        "__pycache__/",
        ".tox/",
        ".gradle/",
        "Pods/",
        ".pnpm-store/",
        "dist/",
        "build/",
        "out/",
        "target/",
        ".next/",
        ".nuxt/",
        ".turbo/",
        ".cache/",
        ".parcel-cache/",
        "coverage/",
        "obj/",
        ".vs/",
        ".idea/",
        ".DS_Store",
        "Thumbs.db",
        "desktop.ini",
        "$RECYCLE.BIN/",
        "System Volume Information/",
        "~$*",
        ".~lock.*#",
        "*.swp",
        "*.tmp",
        ".dropbox",
        ".dropbox.cache/",
        ".sync/",
        ".agenthub/",
        ".agentoffice-*",
    ];
    for rule in EXPECTED {
        assert!(DEFAULT_RULES.contains(rule), "missing design 4.4 rule: {rule}");
    }
    assert_eq!(DEFAULT_RULES.len(), EXPECTED.len());
    for locked in LOCKED_RULES {
        assert!(DEFAULT_RULES.contains(locked), "locked rule not in DEFAULT_RULES: {locked}");
    }

    let root = folder("local-scan-defaults");
    for rule in EXPECTED {
        let sample = match *rule {
            ".git" => "sub/.git/HEAD".to_string(),
            "~$*" => "~$doc.docx".to_string(),
            ".~lock.*#" => ".~lock.a.odt#".to_string(),
            "*.swp" => "edit.swp".to_string(),
            "*.tmp" => "scratch.tmp".to_string(),
            ".agentoffice-*" => ".agentoffice-1.tmp".to_string(),
            dir if dir.ends_with('/') => format!("{dir}x"),
            file => file.to_string(),
        };
        put(&root, &sample, b"x");
    }
    let before = snapshot(&root, true);
    let report = run(&root, &ScanOptions::v1()).unwrap();
    assert!(report.files.is_empty(), "expected no samples imported, got {:?}", report.files);
    assert!(report.ignored >= EXPECTED.len() as u64, "ignored={} < {}", report.ignored, EXPECTED.len());
    assert_eq!(snapshot(&root, true), before);
}

// LK2: the folders an ignore rule left out are named, whichever rule it was; files are only counted.
#[test]
fn folders_left_out_by_a_rule_are_listed_by_name() {
    let root = folder("local-scan-ignored-names");
    for rel in [
        "build/a/b.js",
        "网站/node_modules/x/y.js",
        "子 项目/.git/HEAD",
        "旧素材/1.psd",
        "记录/临时/x",
        "记录/a.log",
        "记录/b.txt",
        "scratch.tmp",
        ".env",
    ] {
        put(&root, rel, b"x");
    }
    put(&root, "记录/.gitignore", "临时/\n*.log\n".as_bytes());
    let user = ["/旧素材/".to_string()];
    let report = run(&root, &ScanOptions { user_rules: &user, ..ScanOptions::v1() }).unwrap();
    // Not what lies inside them, not the sensitive file (listed on its own), and none of the files.
    assert_eq!(report.ignored_dirs, ["build/", "子 项目/.git/", "旧素材/", "网站/node_modules/", "记录/临时/"]);
    assert_eq!(report.ignored, 7, "five folders, scratch.tmp and a.log");
    assert_eq!(report.sensitive, [".env"]);
    let told = super::super::view::report(&report, None);
    assert_eq!(told["ignoredFolders"]["total"], 5);
    assert_eq!(told["ignoredFolders"]["items"][3], serde_json::json!({ "path": "网站/node_modules/" }));

    let nothing = folder("local-scan-ignored-none");
    put(&nothing, "a.txt", b"x");
    let told = super::super::view::report(&run(&nothing, &ScanOptions::v1()).unwrap(), None);
    assert_eq!((&told["ignored"], &told["ignoredFolders"]["total"]), (&0.into(), &0.into()));
}

// LK2: at most `LIST_CAP` names go out, the first in order, with the full count.
#[test]
fn the_list_of_ignored_folders_is_capped_and_says_how_many_there_are() {
    use super::super::view::{LIST_CAP, report};
    let root = folder("local-scan-ignored-many");
    for i in 0..LIST_CAP + 3 {
        fs::create_dir_all(root.join(format!("p{i:04}")).join("dist")).unwrap();
    }
    let told = report(&run(&root, &ScanOptions::v1()).unwrap(), None);
    let list = &told["ignoredFolders"];
    let items = list["items"].as_array().unwrap();
    assert_eq!((list["total"].as_u64(), items.len()), (Some(LIST_CAP as u64 + 3), LIST_CAP));
    assert_eq!((&items[0]["path"], &items[LIST_CAP - 1]["path"]), (&"p0000/dist/".into(), &"p0499/dist/".into()));
}

// L2: real scan counts feed into tier thresholds and top-10 largest top-level folders.
#[test]
fn counts_and_largest_folders_with_small_limits() {
    let root = folder("local-scan-small-limits");
    let mut options = ScanOptions::v1();
    options.thresholds = Thresholds { direct_files: 3, direct_bytes: 1_000, confirm_files: 5, confirm_bytes: 2_000 };

    for i in 0..3 {
        put(&root, &format!("f{i}.txt"), b"x");
    }
    let b3 = snapshot(&root, true);
    let r3 = run(&root, &options).unwrap();
    assert_eq!((r3.total_files, r3.tier), (3, Tier::Direct));
    assert_eq!(snapshot(&root, true), b3);

    put(&root, "f3.txt", b"x");
    let b4 = snapshot(&root, true);
    let r4 = run(&root, &options).unwrap();
    assert_eq!((r4.total_files, r4.tier), (4, Tier::NeedsConfirmation));
    assert_eq!(snapshot(&root, true), b4);

    put(&root, "f4.txt", b"x");
    let b5 = snapshot(&root, true);
    let r5 = run(&root, &options).unwrap();
    assert_eq!((r5.total_files, r5.tier), (5, Tier::NeedsConfirmation));
    assert_eq!(snapshot(&root, true), b5);

    put(&root, "f5.txt", b"x");
    let b6 = snapshot(&root, true);
    let r6 = run(&root, &options).unwrap();
    assert_eq!((r6.total_files, r6.tier), (6, Tier::Refused));
    assert_eq!(snapshot(&root, true), b6);

    let big = folder("local-scan-largest");
    put(&big, "loose.bin", &[0u8; 5000]);
    put(&big, "d01/sub/deep/f.bin", &[0u8; 700]);
    put(&big, "d01/a.bin", &[0u8; 500]);
    put(&big, "d02/a.bin", &[0u8; 1100]);
    put(&big, "d03/a.bin", &[0u8; 1000]);
    put(&big, "d04/a.bin", &[0u8; 900]);
    put(&big, "d05/a.bin", &[0u8; 300]);
    put(&big, "d05/b.bin", &[0u8; 300]);
    put(&big, "d05/c.bin", &[0u8; 200]);
    put(&big, "d06/a.bin", &[0u8; 800]);
    put(&big, "d07/a.bin", &[0u8; 700]);
    put(&big, "d08/a.bin", &[0u8; 600]);
    put(&big, "d09/a.bin", &[0u8; 500]);
    put(&big, "d10/a.bin", &[0u8; 400]);
    put(&big, "d11/a.bin", &[0u8; 200]);
    put(&big, "d12/a.bin", &[0u8; 100]);

    let before_big = snapshot(&big, true);
    let report = run(&big, &ScanOptions::v1()).unwrap();
    assert_eq!(
        report.largest_dirs,
        vec![
            DirSize { rel: "d01/".into(), files: 2, bytes: 1200 },
            DirSize { rel: "d02/".into(), files: 1, bytes: 1100 },
            DirSize { rel: "d03/".into(), files: 1, bytes: 1000 },
            DirSize { rel: "d04/".into(), files: 1, bytes: 900 },
            DirSize { rel: "d05/".into(), files: 3, bytes: 800 },
            DirSize { rel: "d06/".into(), files: 1, bytes: 800 },
            DirSize { rel: "d07/".into(), files: 1, bytes: 700 },
            DirSize { rel: "d08/".into(), files: 1, bytes: 600 },
            DirSize { rel: "d09/".into(), files: 1, bytes: 500 },
            DirSize { rel: "d10/".into(), files: 1, bytes: 400 },
        ]
    );
    assert_eq!(snapshot(&big, true), before_big);
}

// L2: the per-file size limit is inclusive and capped at SINGLE_FILE_CEILING.
#[test]
fn the_single_file_limit_is_inclusive() {
    assert_eq!(SINGLE_FILE_DEFAULT, 52_428_800);
    assert_eq!(SINGLE_FILE_CEILING, 209_715_200);
    let root = folder("local-scan-single-limit");
    put(&root, "exact.bin", &[0u8; 1_000]);
    put(&root, "over.bin", &[0u8; 1_001]);
    let before = snapshot(&root, true);

    let mut options = ScanOptions::v1();
    options.single_file_bytes = 1_000;
    let report = run(&root, &options).unwrap();
    assert_eq!(report.files.iter().map(|e| e.rel.as_str()).collect::<Vec<_>>(), vec!["exact.bin"]);
    assert_eq!(report.too_large, vec![DirSize { rel: "over.bin".into(), files: 1, bytes: 1_001 }]);

    options.single_file_bytes = 209_715_200;
    assert!(run(&root, &options).is_ok());
    assert_eq!(snapshot(&root, true), before);
}

// L2: directory and file links are listed and never followed, leaving both sides untouched.
#[test]
fn links_are_never_followed() {
    let outside = folder("local-scan-links-outside");
    put(&outside, "o1.txt", b"1");
    put(&outside, "o2.txt", b"2");
    put(&outside, "o3.txt", b"3");

    let root = folder("local-scan-links-root");
    put(&root, "inner/f.txt", b"f");
    link_dir(&root.join("to_outside"), &outside);
    link_dir(&root.join("to_inner"), &root.join("inner"));
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("inner/f.txt"), root.join("to_file")).unwrap();

    let before_root = snapshot(&root, true);
    let before_outside = snapshot(&outside, true);
    let report = run(&root, &ScanOptions::v1()).unwrap();

    #[cfg(unix)]
    assert_eq!(report.links, vec!["to_file".to_string(), "to_inner".to_string(), "to_outside".to_string()]);
    #[cfg(not(unix))]
    assert_eq!(report.links, vec!["to_inner".to_string(), "to_outside".to_string()]);
    assert_eq!(report.total_files, 1);
    assert_eq!(report.files.iter().map(|e| e.rel.as_str()).collect::<Vec<_>>(), vec!["inner/f.txt"]);
    assert!(!report.files.iter().any(|e| e.rel.contains("o1") || e.rel.contains("o2") || e.rel.contains("o3")));
    assert_eq!(snapshot(&root, true), before_root);
    assert_eq!(snapshot(&outside, true), before_outside);

    #[cfg(windows)]
    {
        fs::remove_dir(root.join("to_outside")).unwrap();
        fs::remove_dir(root.join("to_inner")).unwrap();
    }
    #[cfg(not(windows))]
    {
        fs::remove_file(root.join("to_outside")).unwrap();
        fs::remove_file(root.join("to_inner")).unwrap();
        fs::remove_file(root.join("to_file")).unwrap();
    }
}

// Neither opened nor gone into, and each in the list by its own name; what is beside them comes in.
#[cfg(windows)]
#[test]
fn names_windows_cannot_use_are_listed_and_their_neighbours_come_in() {
    let root = folder("local-scan-names");
    // Only this way of naming them is taken as it is.
    let exact = fs::canonicalize(&*root).unwrap();
    for name in ["aux.txt", "CON", "NUL", "com1.log", "\u{5c3e}.", "\u{5c3e} "] {
        fs::write(exact.join(name), name).unwrap();
    }
    fs::create_dir(exact.join("dir.")).unwrap();
    fs::write(exact.join("dir.").join("in.txt"), b"in").unwrap();
    put(&root, "\u{5c3e}", b"own");
    put(&root, "dir/in.txt", b"other");
    put(&root, "com0.txt", b"0");
    let fake = Fake { cloud: None, denied: None, opened: RefCell::new(Vec::new()) };
    let report = scan(&root, &ScanOptions::v1(), &fake, &AtomicBool::new(false), &mut |_, _| {}).unwrap();
    let mut files: Vec<&str> = report.files.iter().map(|e| e.rel.as_str()).collect();
    files.sort_unstable();
    assert_eq!(files, ["com0.txt", "dir/in.txt", "\u{5c3e}"]);
    let mut left: Vec<&str> = report.unreadable.iter().map(|s| s.rel.as_str()).collect();
    left.sort_unstable();
    assert_eq!(left, ["CON", "NUL", "aux.txt", "com1.log", "dir./", "\u{5c3e} ", "\u{5c3e}."]);
    assert!(report.unreadable.iter().all(|s| s.reason.contains("未纳入") && s.reason.contains("不会改动")), "{:?}", report.unreadable);
    assert!(fake.opened.borrow().iter().all(|name| ["com0.txt", "in.txt", "\u{5c3e}"].contains(&name.as_str())));
    for name in ["aux.txt", "CON", "NUL", "com1.log", "\u{5c3e}.", "\u{5c3e} "] {
        assert_eq!(fs::read(exact.join(name)).unwrap(), name.as_bytes());
        fs::remove_file(exact.join(name)).unwrap();
    }
    fs::remove_dir_all(exact.join("dir.")).unwrap();
}

#[test]
fn a_file_that_went_away_is_told_in_words() {
    let said = reason(&io::Error::from(io::ErrorKind::NotFound));
    assert!(said.contains("不见了") && !said.contains("os error"), "{said}");
}
