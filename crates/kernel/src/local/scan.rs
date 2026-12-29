//! Scanner for local folder projects (design 4.3, 4.4, 4.6, 4.7): walks the user's folder read
//! only, applies the ignore rules and the per-file limit, and says which import tier the result
//! falls in. It only lists folders, reads metadata, reads `.gitignore` files and opens files for
//! reading to see whether they can be read; a test reads this file to hold that. Nothing calls it
//! yet: the mirror (L3) and the routes (L4) come later.

use std::collections::BTreeMap;
use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use ignore::gitignore::{Gitignore, GitignoreBuilder};

use super::{names, registry};
use crate::workspace_files;

/// 1 GB as the user sees it in the file manager: 1024 × 1024 × 1024 bytes.
pub const GIB: u64 = 1 << 30;
pub const MIB: u64 = 1 << 20;

/// Size limits of one import, counted after the ignore rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Thresholds {
    pub direct_files: u64,
    pub direct_bytes: u64,
    pub confirm_files: u64,
    pub confirm_bytes: u64,
}

impl Thresholds {
    /// v1 (ext-rulings.md, L0 ruling, 12-20): at most 10,000 files and 1 GiB import directly; up to
    /// 20,000 files and 2 GiB only after the user confirms; anything larger is refused.
    pub const V1: Thresholds = Thresholds { direct_files: 10_000, direct_bytes: GIB, confirm_files: 20_000, confirm_bytes: 2 * GIB };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Direct,
    NeedsConfirmation,
    Refused,
}

/// Both dimensions count; the larger tier wins. A limit itself is still inside its tier.
pub fn tier(limits: &Thresholds, files: u64, bytes: u64) -> Tier {
    if files > limits.confirm_files || bytes > limits.confirm_bytes {
        Tier::Refused
    } else if files > limits.direct_files || bytes > limits.direct_bytes {
        Tier::NeedsConfirmation
    } else {
        Tier::Direct
    }
}

/// Files above this size are left out and listed (design 4.6); the user may raise it up to
/// `SINGLE_FILE_CEILING`.
pub const SINGLE_FILE_DEFAULT: u64 = 50 * MIB;
pub const SINGLE_FILE_CEILING: u64 = 200 * MIB;
/// How many of the largest top-level folders a report lists.
pub const LARGEST_DIRS: usize = 10;
/// Windows' classic path limit in UTF-16 units; longer paths are imported and listed.
pub const PATH_WARN_UNITS: usize = 260;
/// The walk stops once this many files are counted; such a scan is refused and `truncated`.
pub const WALK_STOP_FILES: u64 = 100_000;
/// Progress is reported every this many counted files, and once at the end.
pub const PROGRESS_EVERY: u64 = 1_000;
/// Windows `FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`:
/// the content is only in the cloud and reading it would download it.
pub const CLOUD_ATTRIBUTES: u32 = 0x0000_1000 | 0x0004_0000 | 0x0040_0000;
/// macOS `SF_DATALESS` (`sys/stat.h`): an iCloud placeholder file or folder whose content or
/// listing is only in the cloud; reading the file or listing the folder downloads it.
pub const SF_DATALESS: u32 = 0x4000_0000;

/// What a macOS `st_flags` value means for the scanner: the `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`
/// bit of `CLOUD_ATTRIBUTES` for a dataless placeholder, 0 for every other flag (hidden,
/// append-only, …). The numbers of other BSD flags overlap Windows attributes, so they are never
/// passed on as they are.
pub fn bsd_cloud_bits(st_flags: u32) -> u32 {
    if st_flags & SF_DATALESS != 0 { 0x0040_0000 } else { 0 }
}

/// The default ignore list (design 4.4), in `.gitignore` syntax. Sensitive names are not here:
/// they follow `workspace_files::is_sensitive` and are listed on their own.
pub const DEFAULT_RULES: &[&str] = &[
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

/// Default rules the user cannot switch off and no user rule can undo: Git's own folder, the
/// product's data folder and the write-back's temporary files.
pub const LOCKED_RULES: &[&str] = &[".git", ".agenthub/", ".agentoffice-*"];

/// Names of other version control folders: when one is left out below the root, its parent is
/// listed as a nested repository.
const REPOSITORY_NAMES: [&str; 3] = [".git", ".svn", ".hg"];

#[derive(Debug, Clone)]
pub struct ScanOptions<'a> {
    pub thresholds: Thresholds,
    pub single_file_bytes: u64,
    /// Lines of `DEFAULT_RULES` the user switched off (exact text).
    pub disabled_rules: &'a [String],
    /// The user's own rules (`local_projects.ignore_user`), `.gitignore` syntax; `!` re-includes.
    pub user_rules: &'a [String],
    /// UTF-16 length of the folder the files will sit under in a task's work tree, without the
    /// separator; a file is listed in `long_paths` when this + 1 + its relative path > 260.
    pub path_prefix_units: usize,
    /// The walk stops once this many files are counted (`WALK_STOP_FILES` in v1).
    pub stop_after_files: u64,
}

impl ScanOptions<'static> {
    pub fn v1() -> ScanOptions<'static> {
        ScanOptions {
            thresholds: Thresholds::V1,
            single_file_bytes: SINGLE_FILE_DEFAULT,
            disabled_rules: &[],
            user_rules: &[],
            path_prefix_units: 0,
            stop_after_files: WALK_STOP_FILES,
        }
    }
}

/// A file that will be imported. `rel` uses `/`.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub rel: String,
    pub len: u64,
    pub modified: Option<SystemTime>,
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirSize {
    pub rel: String,
    pub files: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub rel: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScanReport {
    /// Imported files, sorted by `rel`.
    pub files: Vec<Entry>,
    pub total_files: u64,
    pub total_bytes: u64,
    pub tier: Tier,
    /// The walk stopped at `stop_after_files`; the totals are a lower bound and the tier is Refused.
    pub truncated: bool,
    /// Largest top-level folders by imported bytes (then files), at most `LARGEST_DIRS`.
    pub largest_dirs: Vec<DirSize>,
    /// Left out: larger than the per-file limit (`files` is 1, `bytes` the size).
    pub too_large: Vec<DirSize>,
    /// Left out: a sensitive name (`workspace_files::is_sensitive`); a user rule `!<path>` brings one back.
    pub sensitive: Vec<String>,
    /// Left out and not followed: symbolic links and Windows junctions.
    pub links: Vec<String>,
    /// Left out: content only in the cloud (Windows attributes, macOS `SF_DATALESS` and `.icloud`
    /// placeholders); a folder ends in `/` and was not entered. A `.gitignore` listed here was not read.
    pub cloud_only: Vec<String>,
    /// Left out: could not be listed or opened (no permission, in use by another program, not a regular file), or on
    /// Windows has a name that programs there cannot use (`names::unusable_on_windows`).
    pub unreadable: Vec<Skipped>,
    /// Left out: names that are not valid Unicode (shown lossily).
    pub unsupported_names: Vec<String>,
    /// Folders below the root that hold their own `.git` / `.svn` / `.hg` (left out); write-back
    /// would change that repository's working files.
    pub nested_repos: Vec<String>,
    /// Imported, but read-only: write-back will not change them.
    pub read_only: Vec<String>,
    /// Imported, with more than one hard link (Linux and macOS only; Windows cannot tell).
    pub hard_links: Vec<String>,
    /// Imported, but longer than `PATH_WARN_UNITS` in a task's work tree.
    pub long_paths: Vec<String>,
    /// Entries left out by an ignore rule (default, `.gitignore` or the user's): folders and files.
    pub ignored: u64,
    /// The folders among them, each ending in `/`; none was entered. The files are only counted.
    pub ignored_dirs: Vec<String>,
}

#[derive(Debug)]
pub enum ScanError {
    NotAbsolute,
    NotADirectory,
    GitRepository { marker: PathBuf },
    RootUnreadable(io::Error),
    UnknownRule(String),
    LockedRule(String),
    BadRule(String),
    FileLimitTooHigh,
    Cancelled,
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScanError::NotAbsolute => write!(f, "文件夹路径必须是完整路径"),
            ScanError::NotADirectory => write!(f, "找不到这个文件夹"),
            ScanError::GitRepository { .. } => write!(f, "这个文件夹在一个 Git 仓库里，请按 Git 项目打开"),
            ScanError::RootUnreadable(e) => write!(f, "读不了这个文件夹: {e}"),
            ScanError::UnknownRule(rule) => write!(f, "默认忽略清单里没有这一条: {rule}"),
            ScanError::LockedRule(rule) => write!(f, "这一条默认忽略规则不能关闭: {rule}"),
            ScanError::BadRule(rule) => write!(f, "忽略规则写法不对: {rule}"),
            ScanError::FileLimitTooHigh => write!(f, "单个文件上限最多 200 MB"),
            ScanError::Cancelled => write!(f, "已取消"),
        }
    }
}

impl std::error::Error for ScanError {}

/// How the scanner looks at a file beyond its metadata; tests substitute it.
pub trait Probe {
    /// Windows `FILE_ATTRIBUTE_*` bits; on macOS `bsd_cloud_bits(st_flags)`; 0 elsewhere. Asked
    /// for files, folders and `.gitignore` files before they are opened, listed or read.
    fn attributes(&self, path: &Path, meta: &Metadata) -> u32;
    /// Opens the file for reading and closes it again; nothing is read.
    fn open(&self, path: &Path) -> io::Result<()>;
}

pub struct Native;

impl Probe for Native {
    fn attributes(&self, _path: &Path, meta: &Metadata) -> u32 {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            meta.file_attributes()
        }
        #[cfg(target_os = "macos")]
        {
            use std::os::macos::fs::MetadataExt;
            bsd_cloud_bits(meta.st_flags())
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = meta;
            0
        }
    }

    fn open(&self, path: &Path) -> io::Result<()> {
        fs::File::open(path).map(drop)
    }
}

fn matcher(root: &Path, lines: &[&str]) -> Result<Gitignore, ScanError> {
    let mut builder = GitignoreBuilder::new(root);
    for line in lines {
        builder.add_line(None, line).map_err(|_| ScanError::BadRule((*line).to_string()))?;
    }
    builder.build().map_err(|e| ScanError::BadRule(e.to_string()))
}

/// The `.gitignore` of a folder, read only when it is a regular file of at most 1 MiB (as
/// `code_index`) whose content is on this computer: a cloud placeholder is not read (reading
/// downloads it); the walk lists it in `cloud_only` and its rules do not apply.
fn gitignore_in(dir: &Path, probe: &dyn Probe) -> Option<Gitignore> {
    let file = dir.join(".gitignore");
    let meta = fs::symlink_metadata(&file).ok()?;
    if !meta.is_file() || meta.len() > MIB || probe.attributes(&file, &meta) & CLOUD_ATTRIBUTES != 0 {
        return None;
    }
    let mut builder = GitignoreBuilder::new(dir);
    builder.add(file);
    builder.build().ok()
}

fn verdict(gi: &Gitignore, path: &Path, is_dir: bool) -> Option<bool> {
    let m = gi.matched(path, is_dir);
    if m.is_ignore() {
        Some(true)
    } else if m.is_whitelist() {
        Some(false)
    } else {
        None
    }
}

enum Decision {
    Keep,
    Ignored,
    Sensitive,
}

struct Rules {
    locked: Gitignore,
    defaults: Gitignore,
    user: Gitignore,
}

impl Rules {
    /// Locked rules first; then the user's rules; then sensitive names; then the folder's own
    /// `.gitignore` files (deepest first); then the default list.
    fn decide(&self, chain: &[Arc<Gitignore>], path: &Path, rel: &str, is_dir: bool) -> Decision {
        if verdict(&self.locked, path, is_dir) == Some(true) {
            return Decision::Ignored;
        }
        match verdict(&self.user, path, is_dir) {
            Some(true) => return Decision::Ignored,
            Some(false) => return Decision::Keep,
            None => {}
        }
        if workspace_files::is_sensitive(rel) {
            return Decision::Sensitive;
        }
        for gi in chain.iter().rev() {
            match verdict(gi, path, is_dir) {
                Some(true) => return Decision::Ignored,
                Some(false) => return Decision::Keep,
                None => {}
            }
        }
        if verdict(&self.defaults, path, is_dir) == Some(true) { Decision::Ignored } else { Decision::Keep }
    }
}

fn reason(error: &io::Error) -> String {
    #[cfg(windows)]
    if matches!(error.raw_os_error(), Some(32) | Some(33)) {
        return "正被其他程序占用".to_string();
    }
    if error.kind() == io::ErrorKind::PermissionDenied {
        return "没有读取权限".to_string();
    }
    if error.kind() == io::ErrorKind::NotFound {
        return "列出来以后就不见了，可能刚被删掉或改名".to_string();
    }
    format!("打不开，系统给的原因是：{error}")
}

fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() { name.to_string() } else { format!("{prefix}/{name}") }
}

#[cfg(unix)]
fn link_count(meta: &Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.nlink()
}

#[cfg(not(unix))]
fn link_count(_meta: &Metadata) -> u64 {
    1
}

/// Walks `root` and returns what an import would take. `progress(files, bytes)` is called every
/// `PROGRESS_EVERY` counted files and once at the end; `cancel` is checked before every folder.
pub fn scan(
    root: &Path,
    options: &ScanOptions<'_>,
    probe: &dyn Probe,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<ScanReport, ScanError> {
    if !root.is_absolute() {
        return Err(ScanError::NotAbsolute);
    }
    let root = registry::normalize(root);
    if !fs::metadata(&root).is_ok_and(|m| m.is_dir()) {
        return Err(ScanError::NotADirectory);
    }
    if let Some(marker) = registry::git_marker(&root) {
        return Err(ScanError::GitRepository { marker });
    }
    if options.single_file_bytes > SINGLE_FILE_CEILING {
        return Err(ScanError::FileLimitTooHigh);
    }
    for rule in options.disabled_rules {
        if LOCKED_RULES.contains(&rule.as_str()) {
            return Err(ScanError::LockedRule(rule.clone()));
        }
        if !DEFAULT_RULES.contains(&rule.as_str()) {
            return Err(ScanError::UnknownRule(rule.clone()));
        }
    }
    let active: Vec<&str> = DEFAULT_RULES.iter().copied().filter(|r| !options.disabled_rules.iter().any(|d| d == r)).collect();
    let user: Vec<&str> = options.user_rules.iter().map(String::as_str).collect();
    let rules = Rules { locked: matcher(&root, LOCKED_RULES)?, defaults: matcher(&root, &active)?, user: matcher(&root, &user)? };

    let mut report = ScanReport {
        files: Vec::new(),
        total_files: 0,
        total_bytes: 0,
        tier: Tier::Direct,
        truncated: false,
        largest_dirs: Vec::new(),
        too_large: Vec::new(),
        sensitive: Vec::new(),
        links: Vec::new(),
        cloud_only: Vec::new(),
        unreadable: Vec::new(),
        unsupported_names: Vec::new(),
        nested_repos: Vec::new(),
        read_only: Vec::new(),
        hard_links: Vec::new(),
        long_paths: Vec::new(),
        ignored: 0,
        ignored_dirs: Vec::new(),
    };
    let mut top: BTreeMap<String, DirSize> = BTreeMap::new();
    let mut stack: Vec<(PathBuf, String, Vec<Arc<Gitignore>>)> = vec![(root.clone(), String::new(), Vec::new())];
    'walk: while let Some((dir, rel_dir, mut chain)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Err(ScanError::Cancelled);
        }
        let read = match fs::read_dir(&dir) {
            Ok(read) => read,
            Err(e) if rel_dir.is_empty() => return Err(ScanError::RootUnreadable(e)),
            Err(e) => {
                report.unreadable.push(Skipped { rel: format!("{rel_dir}/"), reason: reason(&e) });
                continue;
            }
        };
        if let Some(gi) = gitignore_in(&dir, probe) {
            chain.push(Arc::new(gi));
        }
        let mut entries = Vec::new();
        for entry in read {
            match entry {
                Ok(entry) => entries.push(entry),
                Err(e) => report.unreadable.push(Skipped { rel: format!("{rel_dir}/"), reason: reason(&e) }),
            }
        }
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let os_name = entry.file_name();
            let Some(name) = os_name.to_str() else {
                report.unsupported_names.push(join(&rel_dir, &os_name.to_string_lossy()));
                continue;
            };
            let rel = join(&rel_dir, name);
            let path = entry.path();
            // `DirEntry::metadata` does not follow links; on Windows it comes from the listing
            // itself, so a cloud placeholder is not opened.
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                Err(e) => {
                    report.unreadable.push(Skipped { rel, reason: reason(&e) });
                    continue;
                }
            };
            let kind = meta.file_type();
            if kind.is_symlink() {
                report.links.push(rel);
                continue;
            }
            let is_dir = kind.is_dir();
            match rules.decide(&chain, &path, &rel, is_dir) {
                Decision::Ignored => {
                    report.ignored += 1;
                    if !rel_dir.is_empty() && REPOSITORY_NAMES.contains(&name) {
                        report.nested_repos.push(rel_dir.clone());
                    }
                    if is_dir {
                        report.ignored_dirs.push(format!("{rel}/"));
                    }
                    continue;
                }
                Decision::Sensitive => {
                    report.sensitive.push(if is_dir { format!("{rel}/") } else { rel });
                    continue;
                }
                Decision::Keep => {}
            }
            // Never opened, in any way: what Windows makes of such a name can be another file.
            if let Some(why) = names::unusable_on_windows(name).filter(|_| cfg!(windows)) {
                report.unreadable.push(Skipped { rel: if is_dir { format!("{rel}/") } else { rel }, reason: why.to_string() });
                continue;
            }
            if is_dir {
                // A folder whose listing is only in the cloud (OneDrive "online only", iCloud
                // dataless) is not entered: listing it would download it or create placeholders.
                if probe.attributes(&path, &meta) & CLOUD_ATTRIBUTES != 0 {
                    report.cloud_only.push(format!("{rel}/"));
                    continue;
                }
                stack.push((path, rel, chain.clone()));
                continue;
            }
            if !kind.is_file() {
                report.unreadable.push(Skipped { rel, reason: "不是普通文件".to_string() });
                continue;
            }
            if probe.attributes(&path, &meta) & CLOUD_ATTRIBUTES != 0 || name.ends_with(".icloud") {
                report.cloud_only.push(rel);
                continue;
            }
            let len = meta.len();
            if len > options.single_file_bytes {
                report.too_large.push(DirSize { rel, files: 1, bytes: len });
                continue;
            }
            if let Err(e) = probe.open(&path) {
                report.unreadable.push(Skipped { rel, reason: reason(&e) });
                continue;
            }
            report.total_files += 1;
            report.total_bytes += len;
            let read_only = meta.permissions().readonly();
            if read_only {
                report.read_only.push(rel.clone());
            }
            if link_count(&meta) > 1 {
                report.hard_links.push(rel.clone());
            }
            if options.path_prefix_units + 1 + rel.encode_utf16().count() > PATH_WARN_UNITS {
                report.long_paths.push(rel.clone());
            }
            if let Some((first, _)) = rel.split_once('/') {
                let slot = top.entry(first.to_string()).or_insert_with(|| DirSize { rel: format!("{first}/"), files: 0, bytes: 0 });
                slot.files += 1;
                slot.bytes += len;
            }
            report.files.push(Entry { rel, len, modified: meta.modified().ok(), read_only });
            if report.total_files.is_multiple_of(PROGRESS_EVERY) {
                progress(report.total_files, report.total_bytes);
            }
            if report.total_files >= options.stop_after_files {
                report.truncated = true;
                break 'walk;
            }
        }
    }
    progress(report.total_files, report.total_bytes);

    report.files.sort_by(|a, b| a.rel.cmp(&b.rel));
    for list in [&mut report.sensitive, &mut report.links, &mut report.cloud_only, &mut report.unsupported_names, &mut report.read_only] {
        list.sort();
    }
    report.ignored_dirs.sort();
    for list in [&mut report.nested_repos, &mut report.hard_links, &mut report.long_paths] {
        list.sort();
        list.dedup();
    }
    report.unreadable.sort_by(|a, b| a.rel.cmp(&b.rel));
    report.too_large.sort_by(|a, b| a.rel.cmp(&b.rel));
    let mut largest: Vec<DirSize> = top.into_values().collect();
    largest.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(b.files.cmp(&a.files)).then(a.rel.cmp(&b.rel)));
    largest.truncate(LARGEST_DIRS);
    report.largest_dirs = largest;
    report.tier = if report.truncated { Tier::Refused } else { tier(&options.thresholds, report.total_files, report.total_bytes) };
    Ok(report)
}

/// The user's own yes to "this folder is large, import anyway?", with the size they saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserApproval {
    files: u64,
    bytes: u64,
    consent_text_hash: String,
}

impl UserApproval {
    /// Only the route that answers the user's own click may call this (L4, `local/routes.rs`). No
    /// member, position, orchestrator or tool code may: `only_the_user_route_builds_an_approval`
    /// reads every source file to hold that. `None` unless the scan needs confirmation and the
    /// hash of the text the user saw is given.
    pub fn from_user_answer(report: &ScanReport, consent_text_hash: &str) -> Option<UserApproval> {
        (report.tier == Tier::NeedsConfirmation && !consent_text_hash.trim().is_empty()).then(|| UserApproval {
            files: report.total_files,
            bytes: report.total_bytes,
            consent_text_hash: consent_text_hash.to_string(),
        })
    }

    /// The yes the user gave earlier, as `registry::size_consent` reads it back. No other caller.
    pub(super) fn recorded(files: u64, bytes: u64, consent_text_hash: String) -> UserApproval {
        UserApproval { files, bytes, consent_text_hash }
    }

    pub fn files(&self) -> u64 {
        self.files
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub fn consent_text_hash(&self) -> &str {
        &self.consent_text_hash
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    Import,
    AskUser,
    Refuse,
}

/// Direct: import. Refused: refuse, whatever was approved. Needs confirmation: import only with
/// the user's approval of a scan at least as large in both dimensions; otherwise ask the user.
pub fn admit(report: &ScanReport, approval: Option<&UserApproval>) -> Admission {
    match report.tier {
        Tier::Direct => Admission::Import,
        Tier::Refused => Admission::Refuse,
        Tier::NeedsConfirmation => match approval {
            Some(a) if report.total_files <= a.files && report.total_bytes <= a.bytes => Admission::Import,
            _ => Admission::AskUser,
        },
    }
}

#[cfg(test)]
#[path = "scan_tests.rs"]
mod tests;
