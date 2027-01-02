//! The internal copy of a local folder project (design 4.1, 4.3; ext-rulings L5 1–2, L0): a private
//! Git repository at `<data>/local/<id>/mirror`, on branch `main`, holding the files the scanner
//! admitted, byte for byte. `import` builds it in a folder of its own next to that place and moves
//! it there only when everything worked; `sync` brings it up to date and, when anything fails, puts
//! it back exactly at the commit it had; what somebody else left in it goes out of the way first
//! (`mirror/aside.rs`). The user's folder is only read (`Source`); every write goes
//! through `Area`, which refuses any path outside the project's data folder, and a test reads this
//! file to hold that. The only program started is git, through the kernel's child process layer
//! (`worktree::git_limited`: no window, no prompt, a time limit). `jobs.rs` calls it for the
//! routes and, through `work.rs`, for the orchestrator.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use serde_json::json;

use super::scan::{self, Admission, CLOUD_ATTRIBUTES, Entry, Probe, ScanError, ScanOptions, ScanReport, Skipped, UserApproval};
use super::{files, lock, mirror_config, registry, work};
use crate::logging;
use crate::worktree::{self, Ended, NoAnswer};
use aside::Known;

/// The mirror's folder name inside the project's data folder.
pub const MIRROR_DIR: &str = "mirror";
/// An import is built in `<data>/local/<id>/mirror.partial-<random>` and renamed to `mirror`.
pub const STAGING_PREFIX: &str = "mirror.partial-";
/// A file is copied into `.git/agentoffice-copy.<pid>-<seq>-<12-hex>.tmp` first and renamed onto its place.
const COPY_TMP_PREFIX: &str = "agentoffice-copy";

/// Whether `name` is a copy temporary file inside `.git/` (current unique format
/// `agentoffice-copy.<pid>-<seq>-<12-hex>.tmp` or legacy fixed `agentoffice-copy.tmp`).
fn is_copy_tmp_name(name: &str) -> bool {
    crate::fsutil::is_temp_file_name(name, COPY_TMP_PREFIX)
}
/// `core.hooksPath` points at this empty folder inside `.git`: no hook ever runs in a mirror.
pub(crate) const NO_HOOKS: &str = "agentoffice-no-hooks";
/// `IGNORES_KEY` points at this empty file inside `.git`: what a member writes is hidden by the rules
/// of the project (`info/exclude`, its own `.gitignore` files), never by the ignore list the user keeps
/// for all their repositories. That one took delivered files away without a word.
pub(crate) const NO_IGNORES: &str = "agentoffice-no-ignores";
/// Set, it also keeps git from its default place for that list (`$XDG_CONFIG_HOME/git/ignore`,
/// `~/.config/git/ignore`).
const IGNORES_KEY: &str = "core.excludesfile";
/// The same for the attributes the user gives files in all their repositories (`core.attributesFile`, by
/// default `$XDG_CONFIG_HOME/git/attributes`): `merge=ours` or `merge=union` there made one of two
/// members' conflicting edits win, or kept both, without a word. `info/attributes` answers only for the
/// attributes it names; the `.gitattributes` files of the project still count.
pub(crate) const NO_ATTRIBUTES: &str = "agentoffice-no-attributes";
const ATTRIBUTES_KEY: &str = "core.attributesfile";

/// `git add` / `git commit` of an import may take long (design 4.3); they never use the 15 s limit
/// of `worktree.rs`.
pub const IMPORT_GIT_LIMIT: Duration = Duration::from_secs(30 * 60);
pub const SYNC_GIT_LIMIT: Duration = Duration::from_secs(5 * 60);
const SMALL_GIT_LIMIT: Duration = Duration::from_secs(60);
/// Characters of file names in one git command (a Windows command line holds 32,767).
const NAMES_PER_COMMAND: usize = 24_000;
/// A file whose size or modification time differs before and after copying is copied again after
/// `RETRY_PAUSE`; after `COPY_ATTEMPTS` tries it is left out (design 4.3).
pub const COPY_ATTEMPTS: u32 = 3;
pub const RETRY_PAUSE: Duration = Duration::from_millis(500);
/// Moving the finished import into place is tried this often (a virus scanner may still hold a
/// file inside it for a moment).
const MOVE_ATTEMPTS: u32 = 10;
const MOVE_PAUSE: Duration = Duration::from_millis(200);

/// `.git/info/attributes` of every mirror: no line-ending conversion, no filter (LFS), no `ident`,
/// no re-encoding, whatever the user's `.gitattributes` says; blobs are the user's bytes (ruling L5-1).
pub const ATTRIBUTES: &str = "* -text -eol -filter -ident -working-tree-encoding\n";
pub const IDENTITY_NAME: &str = "AgentOffice";
pub const IDENTITY_EMAIL: &str = "agentoffice@localhost.invalid";
/// Repository settings of every mirror (design 4.1); `core.hooksPath`, `own_lists` and, on
/// Windows, `core.filemode=false` are added by `configure`.
pub const FIXED_CONFIG: &[(&str, &str)] = &[
    ("core.autocrlf", "false"),
    ("core.eol", "lf"),
    ("core.safecrlf", "false"),
    ("core.longpaths", "true"),
    // Off: names stay byte for byte as on the user's disk (L5 requirement 4); with it on, git on
    // macOS would record decomposed names in composed form and the check after every commit fails.
    ("core.precomposeunicode", "false"),
    ("core.quotepath", "false"),
    ("core.fsmonitor", "false"),
    ("user.name", IDENTITY_NAME),
    ("user.email", IDENTITY_EMAIL),
    ("commit.gpgsign", "false"),
    ("tag.gpgsign", "false"),
    ("gc.auto", "0"),
    ("maintenance.auto", "false"),
    ("filter.lfs.required", "false"),
];

/// Why a file is left out at copy time (it was admitted by the scan).
pub const CHANGING: &str = "正在被其他程序写入，本次未纳入";
pub const RESERVED: &str = "名字与程序自己要用的 .git 冲突，未纳入";
pub const CASE_TWIN: &str = "与另一个文件只差大小写，未纳入";
pub const NOW_CLOUD: &str = "只在云端，未纳入";
pub const GONE: &str = "复制时已不在，未纳入";
/// It grew past the per-file limit after the scan admitted it.
pub const NOW_TOO_LARGE: &str = "复制时已超过单个文件的上限，未纳入";
pub const NOT_REGULAR: &str = "复制时已不是普通文件，未纳入";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Scanning,
    Copying,
    Recording,
}

#[derive(Debug)]
pub enum MirrorError {
    Scan(ScanError),
    /// The scan needs the user's yes and there is none, or the folder grew past what they approved.
    NeedsApproval(Box<ScanReport>),
    /// Too large; no approval lets it in.
    Refused(Box<ScanReport>),
    /// The data folder holds the user's folder or lies inside it.
    Overlap,
    /// A write outside the data folder was refused (a bug, never the user's doing).
    Outside(PathBuf),
    /// One of the copy's own folders was replaced by a link (or junction): what is written there
    /// would land somewhere else.
    Linked(PathBuf),
    AlreadyImported,
    NotImported,
    Cancelled,
    DiskFull,
    Io(String),
    Git(String),
    /// Git gave no answer (it ran out of time, could not be started): nothing is known to be wrong with the copy.
    GitSilent {
        /// Which command, and how it ended.
        said: String,
        silent: NoAnswer,
    },
    /// After recording, the mirror still had uncommitted differences.
    Unclean(String),
    /// A write-back or an undo stopped in the middle and could not be ended; the words for the user.
    HalfWritten(String),
    /// Something in the mirror is nowhere else and could not be put aside, so nothing was cleared; the words for the user.
    OnlyHere(String),
    /// Something is in the way that this program must not take away; the words for the user say what it
    /// is and what to do, because trying again alone never helps.
    Blocked(String),
}

impl std::fmt::Display for MirrorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MirrorError::Scan(e) => write!(f, "{e}"),
            MirrorError::NeedsApproval(_) => write!(f, "这个文件夹较大，需要你确认后才能导入"),
            MirrorError::Refused(_) => write!(f, "这个文件夹太大，不能导入"),
            MirrorError::Overlap => write!(f, "程序保存文件的位置不能在你的文件夹里，你的文件夹也不能在它里面"),
            MirrorError::Outside(p) => write!(f, "拒绝写到数据目录以外: {}", p.display()),
            MirrorError::Linked(p) => write!(f, "程序里保存的那一份中，有文件夹被换成了链接: {}", p.display()),
            MirrorError::AlreadyImported => write!(f, "这个项目已经导入过了"),
            MirrorError::NotImported => write!(f, "这个项目还没有导入"),
            MirrorError::Cancelled => write!(f, "已取消"),
            MirrorError::DiskFull => write!(f, "磁盘空间不够，已撤销这次导入"),
            MirrorError::Io(e) => write!(f, "保存文件失败: {e}"),
            MirrorError::Git(e) => write!(f, "git 失败: {e}"),
            MirrorError::GitSilent { said, .. } => f.write_str(said),
            MirrorError::HalfWritten(why) | MirrorError::OnlyHere(why) | MirrorError::Blocked(why) => write!(f, "{why}"),
            MirrorError::Unclean(e) => write!(f, "程序里保存的那一份记录后仍有差异: {e}"),
        }
    }
}

impl std::error::Error for MirrorError {}

impl MirrorError {
    /// Of a git `command` that did not end well. An error Git reported itself is something it said.
    pub(super) fn of_git(command: &str, why: NoAnswer) -> MirrorError {
        match why.ended {
            Ended::Exited => MirrorError::Git(format!("git {command}: {}", why.in_full())),
            _ => MirrorError::GitSilent { said: format!("git {command}: {why}"), silent: why },
        }
    }
}

fn io_error(what: &str, e: io::Error) -> MirrorError {
    if e.kind() == io::ErrorKind::StorageFull { MirrorError::DiskFull } else { MirrorError::Io(format!("{what}: {e}")) }
}

/// Size, time and kind of a user file at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub len: u64,
    pub modified: Option<SystemTime>,
    pub is_file: bool,
    pub cloud: bool,
    pub executable: bool,
}

/// How the mirror reads the user's folder; tests substitute it. Everything here only reads.
pub trait Source: Probe {
    /// The file's stamp without following links.
    fn stamp(&self, path: &Path) -> io::Result<Stamp> {
        let meta = fs::symlink_metadata(path)?;
        Ok(Stamp {
            len: meta.len(),
            modified: meta.modified().ok(),
            is_file: meta.is_file(),
            cloud: self.attributes(path, &meta) & CLOUD_ATTRIBUTES != 0,
            executable: executable(&meta),
        })
    }

    /// Opens the file for reading.
    fn read(&self, path: &Path) -> io::Result<File> {
        File::open(path)
    }

    /// Called after each file is in place in the mirror. An error stops the import or sync as if
    /// writing the mirror had failed; tests inject a full disk or a cancel here.
    fn copied(&self, _rel: &str) -> io::Result<()> {
        Ok(())
    }
}

impl Source for scan::Native {}

#[cfg(unix)]
fn executable(meta: &Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn executable(_meta: &Metadata) -> bool {
    false
}

/// What an import or a sync did.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// The mirror's `main` after the operation.
    pub head: String,
    /// A new commit was made (an import always makes one; a sync only when something changed).
    pub committed: bool,
    pub copied: u64,
    pub copied_bytes: u64,
    /// Files removed from the mirror because they are gone from the folder or now left out by a rule.
    pub deleted: u64,
    /// Admitted by the scan but left out at copy time (changing, unreadable now, a reserved name, a
    /// case twin); listed for the user.
    pub skipped: Vec<Skipped>,
    /// Sync: files the mirror keeps at their last content because they cannot be read now.
    pub kept: Vec<String>,
    /// Sync: the mirror had uncommitted changes (an earlier run was killed) and was reset first.
    pub repaired: bool,
    pub report: ScanReport,
}

/// The size and the time of a file.
type Stamped = (u64, Option<SystemTime>);

/// One project's data folder `<data>/local/<id>` and the user's folder it mirrors. The only place
/// this module writes is inside `base`.
#[derive(Debug, Clone)]
pub struct Area {
    base: PathBuf,
    root: PathBuf,
    /// The files `place` has put into the mirror, as they were then: size and time.
    placed: Arc<Mutex<BTreeMap<PathBuf, Stamped>>>,
}

/// `path` with its real spelling: the longest existing ancestor through `registry::normalize`, the
/// rest as given.
fn resolve(path: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut cur = path.to_path_buf();
    loop {
        if fs::symlink_metadata(&cur).is_ok() {
            let mut out = registry::normalize(&cur);
            for part in rest.iter().rev() {
                out.push(part);
            }
            return out;
        }
        match (cur.file_name().map(|n| n.to_os_string()), cur.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name);
                cur = parent.to_path_buf();
            }
            _ => return path.to_path_buf(),
        }
    }
}

fn is_link(path: &Path) -> Result<bool, MirrorError> {
    files::is_link(path).map_err(|e| io_error("查看程序里保存的那一份", e))
}

fn plain(path: &Path) -> bool {
    path.is_absolute() && path.components().all(|c| !matches!(c, Component::ParentDir | Component::CurDir))
}

impl Area {
    /// `base` must be a full path without `..` that neither holds `root` nor lies inside it. Neither
    /// it nor the folder it is in may be a link: following one would build, or clean up, a copy there.
    pub fn new(base: &Path, root: &Path) -> Result<Area, MirrorError> {
        if !plain(base) || !root.is_absolute() {
            return Err(MirrorError::Outside(base.to_path_buf()));
        }
        for own in base.parent().into_iter().chain([base]) {
            if is_link(own)? {
                return Err(MirrorError::Linked(own.to_path_buf()));
            }
        }
        let base = resolve(base);
        let root = registry::normalize(root);
        if base.starts_with(&root) || root.starts_with(&base) {
            return Err(MirrorError::Overlap);
        }
        Ok(Area { base, root, placed: Arc::default() })
    }

    pub fn base(&self) -> &Path {
        &self.base
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn mirror(&self) -> PathBuf {
        self.base.join(MIRROR_DIR)
    }

    /// `path` lies inside `base`, by its name and on the disk: no folder on the way to it is a link.
    fn check(&self, path: &Path) -> Result<(), MirrorError> {
        if !plain(path) || !path.starts_with(&self.base) || path == self.base {
            return Err(MirrorError::Outside(path.to_path_buf()));
        }
        for dir in path.ancestors().skip(1).take_while(|dir| dir.starts_with(&self.base)) {
            if is_link(dir)? {
                return Err(MirrorError::Linked(dir.to_path_buf()));
            }
        }
        Ok(())
    }

    /// Before git works on the copy: the copy and its `.git` are plain folders and nothing inside
    /// `.git` is a link. Git never writes through a symbolic link in the working tree, but on Windows
    /// it follows a junction, so links found there are taken out (the link only, never what it leads
    /// to); git then puts back what it has recorded at that place.
    fn free_of_links(&self) -> Result<(), MirrorError> {
        self.free_of_links_by(&mut |dir| fs::read_dir(dir))
    }

    /// `list` is `fs::read_dir`, but in a test. While an undo looks, the end of its run takes its candidate's
    /// folder out of `.git/worktrees`: what is gone by the time it is looked at has no link in it.
    fn free_of_links_by(&self, list: &mut dyn FnMut(&Path) -> io::Result<fs::ReadDir>) -> Result<(), MirrorError> {
        let git_dir = self.mirror().join(".git");
        self.each_link(list, &mut |path| match path.starts_with(&git_dir) {
            true => Err(MirrorError::Linked(path.to_path_buf())),
            false if cfg!(windows) => self.unlink(path),
            false => Ok(()),
        })
    }

    /// Refuses what [`Area::free_of_links`] refuses, and changes nothing: for a copy that somebody reads. A link in the
    /// place of one of the lists of its own is no reason either: `work::mark` takes it out before any run starts.
    fn has_no_bad_links(&self) -> Result<(), MirrorError> {
        let (git_dir, own) = (self.mirror().join(".git"), own_lists(&self.mirror()));
        let ours = |path: &Path| own.iter().any(|(_, file)| file == path);
        self.each_link(&mut |dir| fs::read_dir(dir), &mut |path| match path.starts_with(&git_dir) && !ours(path) {
            true => Err(MirrorError::Linked(path.to_path_buf())),
            false => Ok(()),
        })
    }

    /// The copy and its `.git` are plain folders; `found` is told of every link in them.
    fn each_link(
        &self,
        list: &mut dyn FnMut(&Path) -> io::Result<fs::ReadDir>,
        found: &mut dyn FnMut(&Path) -> Result<(), MirrorError>,
    ) -> Result<(), MirrorError> {
        let mirror = self.mirror();
        let git_dir = mirror.join(".git");
        for own in [&self.base, &mirror, &git_dir] {
            if is_link(own)? {
                return Err(MirrorError::Linked(own.clone()));
            }
        }
        let look = |e| io_error("查看程序里保存的那一份", e);
        let gone = |e: &io::Error| e.kind() == io::ErrorKind::NotFound;
        let mut open = vec![mirror.clone()];
        while let Some(dir) = open.pop() {
            let entries = match list(&dir) {
                Err(e) if gone(&e) && dir != mirror && dir != git_dir => continue,
                entries => entries.map_err(look)?,
            };
            for entry in entries {
                let entry = match entry {
                    Err(e) if gone(&e) && dir != mirror && dir != git_dir => break,
                    entry => entry.map_err(look)?,
                };
                let kind = match entry.file_type() {
                    Err(e) if gone(&e) => continue,
                    kind => kind.map_err(look)?,
                };
                let path = entry.path();
                if kind.is_dir() {
                    open.push(path);
                } else if !kind.is_file() && is_link(&path)? {
                    found(&path)?;
                }
            }
        }
        Ok(())
    }

    /// `path` is a file this area has put there, and nobody has changed it since.
    fn has_placed(&self, path: &Path, now: &Metadata) -> bool {
        let placed = self.placed.lock().unwrap_or_else(|p| p.into_inner());
        placed.get(path).is_some_and(|(len, modified)| modified.is_some() && (*len, *modified) == (now.len(), now.modified().ok()))
    }

    // --- Area: every write of this module is below this line ---

    /// Creates the data folder (0700 on Linux and macOS: the mirror holds copies of the user's files).
    fn prepare(&self) -> Result<(), MirrorError> {
        fs::create_dir_all(&self.base).map_err(|e| io_error("建数据目录", e))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&self.base, fs::Permissions::from_mode(0o700)).map_err(|e| io_error("设数据目录权限", e))?;
        }
        Ok(())
    }

    fn make_dir(&self, dir: &Path) -> Result<(), MirrorError> {
        self.check(dir)?;
        fs::create_dir_all(dir).map_err(|e| io_error("建文件夹", e))
    }

    fn put(&self, path: &Path, bytes: &[u8]) -> Result<(), MirrorError> {
        self.check(path)?;
        fs::write(path, bytes).map_err(|e| io_error("写文件", e))
    }

    /// `path`, a file of this program's own, is there and empty afterwards, whatever its rights were or
    /// where a link in its place led. A folder there is not ours to take away.
    fn empty(&self, path: &Path) -> Result<(), MirrorError> {
        self.check(path)?;
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() && meta.len() == 0 => return Ok(()),
            Ok(meta) if meta.is_dir() => {
                return Err(MirrorError::Blocked(format!(
                    "{} 应该是程序自己的一个空文件，现在却是一个文件夹。程序不会替你删它：请把这个文件夹移走或删掉，然后再试一次。",
                    path.display()
                )));
            }
            Ok(_) if is_link(path)? => self.unlink(path)?,
            Ok(_meta) => {
                // NTFS on a current Windows removes a read-only file as it is; other file systems refuse.
                #[cfg(windows)]
                if _meta.permissions().readonly() {
                    let mut permissions = _meta.permissions();
                    #[allow(clippy::permissions_set_readonly_false)] // Windows: the one flag of the file
                    permissions.set_readonly(false);
                    fs::set_permissions(path, permissions).map_err(|e| io_error("写文件", e))?;
                }
                self.discard(path)?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_error("写文件", e)),
        }
        fs::write(path, b"").map_err(|e| io_error("写文件", e))
    }

    /// A new file in the project's data folder.
    fn create(&self, path: &Path) -> Result<File, MirrorError> {
        self.check(path)?;
        File::create_new(path).map_err(|e| io_error("建临时文件", e))
    }

    /// Copies `reader` into a brand-new temp file in `tmp_dir` and gives it `modified`. A failed
    /// read is returned as `Ok(Err)` after removing the temp file (the user's file, not the disk);
    /// a failed write removes the temp file and is an error.
    fn fill(&self, tmp_dir: &Path, reader: &mut dyn Read, modified: Option<SystemTime>) -> Result<io::Result<(PathBuf, u64)>, MirrorError> {
        self.check(tmp_dir)?;
        let (tmp, mut out) = crate::fsutil::create_new_temp_file(tmp_dir, COPY_TMP_PREFIX).map_err(|e| io_error("建临时文件", e))?;
        let mut buf = vec![0u8; 256 * 1024];
        let mut total = 0u64;
        loop {
            let n = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    drop(out);
                    let _ = fs::remove_file(&tmp);
                    return Ok(Err(e));
                }
            };
            if let Err(e) = out.write_all(&buf[..n]) {
                drop(out);
                let _ = fs::remove_file(&tmp);
                return Err(io_error("保存文件", e));
            }
            total += n as u64;
        }
        if let Some(time) = modified
            && let Err(e) = out.set_modified(time)
        {
            drop(out);
            let _ = fs::remove_file(&tmp);
            return Err(io_error("设修改时间", e));
        }
        Ok(Ok((tmp, total)))
    }

    /// Moves the filled `tmp` onto `dest` (replacing a file, or an empty folder, of that name).
    /// Removes `tmp` if placing fails.
    fn place(&self, tmp: &Path, dest: &Path, executable: bool) -> Result<(), MirrorError> {
        self.check(tmp)?;
        self.check(dest)?;
        let result = (|| -> Result<(), MirrorError> {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = if executable { 0o755 } else { 0o644 };
                fs::set_permissions(tmp, fs::Permissions::from_mode(mode)).map_err(|e| io_error("设权限", e))?;
            }
            #[cfg(not(unix))]
            let _ = executable;
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| io_error("建文件夹", e))?;
            }
            if fs::symlink_metadata(dest).is_ok_and(|m| m.is_dir()) {
                fs::remove_dir(dest).map_err(|e| io_error("删空文件夹", e))?;
            }
            let filled = fs::symlink_metadata(tmp).ok();
            fs::rename(tmp, dest).map_err(|e| io_error("保存文件", e))?;
            if let Some(meta) = filled {
                let as_put = (meta.len(), meta.modified().ok());
                self.placed.lock().unwrap_or_else(|p| p.into_inner()).insert(dest.to_path_buf(), as_put);
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }

    /// Moves a file, a link or a whole folder of the mirror to `dest`, where nothing is: all of it or nothing.
    fn move_out(&self, path: &Path, dest: &Path) -> Result<(), MirrorError> {
        self.check(path)?;
        self.check(dest)?;
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| io_error("建文件夹", e))?;
        }
        let mut last = Ok(());
        for attempt in 0..3 {
            if attempt > 0 {
                std::thread::sleep(MOVE_PAUSE);
            }
            match fs::rename(path, dest) {
                Ok(()) => return Ok(()),
                Err(e) => last = Err(io_error("挪开文件", e)),
            }
        }
        last
    }

    /// Removes a file, then every folder above it that became empty, up to (not including) `top`.
    fn delete(&self, path: &Path, top: &Path) -> Result<(), MirrorError> {
        self.check(path)?;
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_error("删文件", e)),
        }
        let mut dir = path.parent();
        while let Some(d) = dir {
            if d == top || !d.starts_with(top) || fs::remove_dir(d).is_err() {
                break;
            }
            dir = d.parent();
        }
        Ok(())
    }

    /// Removes the link at `path`, not what it leads to: neither call below follows a link, and
    /// `remove_dir` takes a junction away without looking into it.
    fn unlink(&self, path: &Path) -> Result<(), MirrorError> {
        self.check(path)?;
        if !is_link(path)? {
            return Ok(());
        }
        fs::remove_dir(path).or_else(|_| fs::remove_file(path)).map_err(|e| io_error("删链接", e))
    }

    fn discard(&self, path: &Path) -> Result<(), MirrorError> {
        self.check(path)?;
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io_error("删临时文件", e)),
        }
    }

    /// Removes any leftover copy temp files (both unique and legacy fixed names) inside `git_dir`.
    fn discard_copy_tmps(&self, git_dir: &Path) -> Result<(), MirrorError> {
        self.check(git_dir)?;
        let entries = match fs::read_dir(git_dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(io_error("删临时文件", e)),
        };
        for entry in entries.flatten() {
            if entry.file_name().to_str().is_some_and(is_copy_tmp_name) {
                self.discard(&entry.path())?;
            }
        }
        Ok(())
    }

    /// Removes a whole staging folder `<base>/mirror.partial-*`; nothing else.
    pub(crate) fn drop_staging(&self, dir: &Path) -> Result<(), MirrorError> {
        self.check(dir)?;
        let ours = dir.parent() == Some(self.base.as_path())
            && dir.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(STAGING_PREFIX));
        if !ours {
            return Err(MirrorError::Outside(dir.to_path_buf()));
        }
        let mut last = Ok(());
        for attempt in 0..3 {
            if attempt > 0 {
                std::thread::sleep(MOVE_PAUSE);
            }
            match fs::remove_dir_all(dir) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(e) => last = Err(io_error("删没做完的那一份", e)),
            }
        }
        last
    }

    pub(crate) fn move_into_place(&self, staging: &Path, mirror: &Path) -> Result<(), MirrorError> {
        self.check(staging)?;
        self.check(mirror)?;
        let mut last = Ok(());
        for attempt in 0..MOVE_ATTEMPTS {
            if attempt > 0 {
                std::thread::sleep(MOVE_PAUSE);
            }
            match fs::rename(staging, mirror) {
                Ok(()) => return Ok(()),
                Err(e) => last = Err(io_error("把保存的那一份放到位", e)),
            }
        }
        last
    }

    // --- end of Area: no write below this line ---
}

/// `rel` (with `/`) below `base`, one component at a time.
fn under(base: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(base.to_path_buf(), |p, part| p.join(part))
}

/// A name the mirror's own `.git` could be reached through: `.git` in any case, with trailing dots
/// or spaces, an NTFS stream suffix or HFS-ignored characters, and the 8.3 short names `git~<n>`.
pub fn is_reserved_name(name: &str) -> bool {
    let visible: String = name
        .chars()
        .filter(|c| !matches!(c, '\u{200c}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{206a}'..='\u{206f}' | '\u{feff}'))
        .collect::<String>()
        .to_ascii_lowercase();
    let stem = visible.split(':').next().unwrap_or("").trim_end_matches(['.', ' ']);
    stem == ".git" || stem.strip_prefix("git~").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Relative paths that would land on the same name in a mirror on a case-insensitive disk (Windows,
/// macOS): equal ignoring case, or a file equal ignoring case to a folder of another path.
pub fn case_twins(rels: &[&str]) -> BTreeSet<String> {
    let mut by_lower: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    let mut dirs: BTreeSet<String> = BTreeSet::new();
    for rel in rels {
        let lower = rel.to_lowercase();
        let mut cut = lower.as_str();
        while let Some((parent, _)) = cut.rsplit_once('/') {
            dirs.insert(parent.to_string());
            cut = parent;
        }
        by_lower.entry(lower).or_default().push(rel);
    }
    let mut out = BTreeSet::new();
    for (lower, group) in by_lower {
        if group.len() > 1 || dirs.contains(&lower) {
            out.extend(group.into_iter().map(str::to_string));
        }
    }
    out
}

/// The admitted files the mirror can hold, and the ones it cannot (reserved names, case twins).
fn screen(files: &[Entry]) -> (Vec<&Entry>, Vec<Skipped>) {
    let rels: Vec<&str> = files.iter().map(|e| e.rel.as_str()).collect();
    let twins = if cfg!(any(windows, target_os = "macos")) { case_twins(&rels) } else { BTreeSet::new() };
    let mut keep = Vec::new();
    let mut skipped = Vec::new();
    for entry in files {
        if entry.rel.split('/').any(is_reserved_name) {
            skipped.push(Skipped { rel: entry.rel.clone(), reason: RESERVED.to_string() });
        } else if twins.contains(&entry.rel) {
            skipped.push(Skipped { rel: entry.rel.clone(), reason: CASE_TWIN.to_string() });
        } else {
            keep.push(entry);
        }
    }
    (keep, skipped)
}

fn read_problem(error: &io::Error) -> String {
    #[cfg(windows)]
    if matches!(error.raw_os_error(), Some(32) | Some(33)) {
        return "正被其他程序占用，未纳入".to_string();
    }
    match error.kind() {
        io::ErrorKind::NotFound => GONE.to_string(),
        io::ErrorKind::PermissionDenied => "没有读取权限，未纳入".to_string(),
        _ => format!("读不了，未纳入: {error}"),
    }
}

enum Copied {
    Done(u64),
    Skipped(String),
}

/// Copies one user file onto `dest` through a fresh temp file inside `tmp_dir` (`.git/`):
/// stamp, read, stamp again; a file that changed meanwhile is tried `COPY_ATTEMPTS` times.
/// The per-file limit `max` is checked again here, and no more is ever read than the file had
/// at the first stamp: it may have grown since the scan, or grow while it is read. Problems of
/// the user's file come back as `Skipped`; problems of the mirror are errors.
fn copy_one(area: &Area, source: &dyn Source, max: u64, src: &Path, tmp_dir: &Path, dest: &Path) -> Result<Copied, MirrorError> {
    for attempt in 0..COPY_ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(RETRY_PAUSE);
        }
        let before = match source.stamp(src) {
            Ok(stamp) => stamp,
            Err(e) => return Ok(Copied::Skipped(read_problem(&e))),
        };
        if !before.is_file {
            return Ok(Copied::Skipped(NOT_REGULAR.to_string()));
        }
        if before.cloud {
            return Ok(Copied::Skipped(NOW_CLOUD.to_string()));
        }
        if before.len > max {
            return Ok(Copied::Skipped(NOW_TOO_LARGE.to_string()));
        }
        let mut reader = match source.read(src) {
            // One byte more than expected is enough to see that it grew.
            Ok(file) => file.take(before.len.saturating_add(1)),
            Err(e) => return Ok(Copied::Skipped(read_problem(&e))),
        };
        let filled = area.fill(tmp_dir, &mut reader, before.modified)?;
        drop(reader);
        let (tmp, written) = match filled {
            Ok(pair) => pair,
            Err(e) => return Ok(Copied::Skipped(read_problem(&e))),
        };
        let after = source.stamp(src).ok();
        if after == Some(before) && written == before.len {
            area.place(&tmp, dest, before.executable)?;
            return Ok(Copied::Done(written));
        }
        area.discard(&tmp)?;
    }
    Ok(Copied::Skipped(CHANGING.to_string()))
}

/// The mirror's identity for git's environment: `GIT_AUTHOR_*` and `GIT_COMMITTER_*` win over
/// `user.name` / `user.email`, and a user who has them set would sign the internal copy.
const IDENTITY_ENV: &[(&str, &str)] = &[
    ("GIT_AUTHOR_NAME", IDENTITY_NAME),
    ("GIT_AUTHOR_EMAIL", IDENTITY_EMAIL),
    ("GIT_COMMITTER_NAME", IDENTITY_NAME),
    ("GIT_COMMITTER_EMAIL", IDENTITY_EMAIL),
];

async fn run_git(cwd: &Path, args: &[&str], limit: Duration) -> Result<String, MirrorError> {
    #[cfg(test)]
    config_tests::git_starts(cwd, args);
    let out = worktree::git_with_env(cwd, args, limit, IDENTITY_ENV).await;
    #[cfg(test)]
    config_tests::git_ended(cwd, args);
    out.printed().map_err(|why| {
        let name = args.iter().find(|a| !a.starts_with("--")).copied().unwrap_or("");
        MirrorError::of_git(name, why)
    })
}

/// One git command on the repository at `repo`, which is named explicitly (`--git-dir`,
/// `--work-tree`): if its `.git` were missing, git fails instead of walking up to a repository
/// around the data folder (a home folder kept in Git) and resetting or cleaning that one.
async fn git(repo: &Path, args: &[&str], limit: Duration) -> Result<String, MirrorError> {
    let git_dir = format!("--git-dir={}", repo.join(".git").to_string_lossy());
    let work_tree = format!("--work-tree={}", repo.to_string_lossy());
    let mut argv: Vec<&str> = vec![&git_dir, &work_tree];
    argv.extend_from_slice(args);
    match run_git(repo, &argv, limit).await {
        Err(MirrorError::Git(msg)) => match super::killed_locks::explain_lock_error(repo, &msg) {
            Some(why) => Err(MirrorError::Blocked(why)),
            None => Err(MirrorError::Git(msg)),
        },
        other => other,
    }
}

/// Every file git has recorded, by its name with `/`.
async fn recorded(repo: &Path, limit: Duration) -> Result<BTreeSet<String>, MirrorError> {
    Ok(git(repo, &["ls-files", "-z"], limit).await?.split('\0').filter(|s| !s.is_empty()).map(str::to_string).collect())
}

/// After a commit: nothing left uncommitted, and git recorded exactly `expected` (git can drop a
/// file without an error, for example a path too long for it).
async fn verify(repo: &Path, expected: &BTreeSet<String>, limit: Duration) -> Result<(), MirrorError> {
    let left = status(repo, limit).await?;
    if !left.is_empty() {
        return Err(MirrorError::Unclean(left.replace('\0', " ")));
    }
    let listed = recorded(repo, limit).await?;
    if &listed != expected {
        let missing: Vec<&String> = expected.difference(&listed).take(5).collect();
        let extra: Vec<&String> = listed.difference(expected).take(5).collect();
        return Err(MirrorError::Unclean(format!("missing {missing:?}, unexpected {extra:?}")));
    }
    Ok(())
}

async fn head(mirror: &Path) -> Result<String, MirrorError> {
    Ok(git(mirror, &["rev-parse", "--verify", "HEAD"], SMALL_GIT_LIMIT).await?.trim().to_string())
}

async fn status(mirror: &Path, limit: Duration) -> Result<String, MirrorError> {
    git(mirror, &["--no-optional-locks", "status", "--porcelain=v1", "-z", "--untracked-files=all"], limit).await
}

/// Writes `settings` into the `.git/config` that `git init` made, all at once: one process for each
/// takes seconds on a busy machine. Git then reads the file back, and a setting it does not see as
/// meant is an error. The import still builds in its staging folder, which any error removes, so a
/// file written in part is never used.
async fn record_settings(area: &Area, repo: &Path, settings: &[(&str, &str)]) -> Result<Vec<u8>, MirrorError> {
    let file = repo.join(".git").join("config");
    let from_init = fs::read_to_string(&file).map_err(|e| io_error("读 git 设置", e))?;
    let config_text = mirror_config::with_settings(&from_init, settings);
    area.put(&file, config_text.as_bytes())?;
    read_back(repo, settings).await?.map_err(MirrorError::Git)?;
    Ok(config_text.into_bytes())
}

/// Whether git reads `settings` from the repository's own config as they are meant.
async fn read_back(repo: &Path, settings: &[(&str, &str)]) -> Result<Result<(), String>, MirrorError> {
    let listed = git(repo, &["config", "--local", "--list", "-z"], SMALL_GIT_LIMIT).await?;
    Ok(mirror_config::check(&listed, settings))
}

/// `git config` for a copy in use. The lock git leaves behind when it is killed keeps every later one
/// out; whose it is cannot be told, so it stays and the user hears of it.
async fn set_config(repo: &Path, key: &str, value: &str) -> Result<(), MirrorError> {
    let done = git(repo, &["config", "--local", "--replace-all", key, value], SMALL_GIT_LIMIT).await;
    let lock = repo.join(".git").join("config.lock");
    match done {
        Err(MirrorError::Git(_)) if fs::symlink_metadata(&lock).is_ok() => Err(MirrorError::Blocked(format!(
            "git 的设置文件被锁住了：{}。可能是另一个 git 正在用它，也可能是上次异常退出留下的。请先等几秒再试；如果还是这样，确认没有别的 git 在运行后，删掉这个锁文件再试。",
            lock.display()
        ))),
        done => done.map(drop),
    }
}

/// The settings that point git at the empty files of the copy at `mirror`, in place of the lists the user
/// keeps for all their repositories.
fn own_lists(mirror: &Path) -> [(&'static str, PathBuf); 2] {
    [(IGNORES_KEY, NO_IGNORES), (ATTRIBUTES_KEY, NO_ATTRIBUTES)].map(|(key, name)| (key, mirror.join(".git").join(name)))
}

/// The files of `own_lists` are there and empty.
fn empty_lists(area: &Area) -> Result<(), MirrorError> {
    own_lists(&area.mirror()).iter().try_for_each(|(_, file)| area.empty(file))
}

/// The mirror's ignore list and attributes for all repositories are its own empty files. An import sets
/// them up; copies made before that get them here, before a sync looks at them and before any run starts
/// on them (`work::mark`), also one that goes on without a sync. An error means that a member's work could
/// still go missing without a word, so nothing may start. Git itself changes the config of a copy that
/// is in use: it replaces the file whole.
pub async fn only_own_lists(area: &Area) -> Result<(), MirrorError> {
    empty_lists(area)?;
    let mirror = area.mirror();
    let wanted = own_lists(&mirror).map(|(key, file)| (key, file.to_string_lossy().into_owned()));
    let wanted = wanted.each_ref().map(|(key, place)| (*key, place.as_str()));
    if read_back(&mirror, &wanted).await?.is_ok() {
        return Ok(());
    }
    for (key, place) in wanted {
        if read_back(&mirror, &[(key, place)]).await?.is_err() {
            set_config(&mirror, key, place).await?;
        }
    }
    read_back(&mirror, &wanted).await?.map_err(MirrorError::Git)
}

/// Computes the exact `.git/config` text for a mirror that will live at `final_place`, given the
/// initial `.git/config` written by `git init --template=`.
pub(crate) fn expected_config(from_init: &str, final_place: &Path) -> String {
    let hooks = final_place.join(".git").join(NO_HOOKS);
    let hooks_text = hooks.to_string_lossy();
    let mut settings: Vec<(&str, &str)> = FIXED_CONFIG.to_vec();
    settings.push(("core.hookspath", &hooks_text));
    let lists = own_lists(final_place).map(|(key, file)| (key, file.to_string_lossy().into_owned()));
    settings.extend(lists.iter().map(|(key, place)| (*key, place.as_str())));
    if cfg!(windows) {
        settings.push(("core.filemode", "false"));
    }
    mirror_config::with_settings(from_init, &settings)
}

/// Verifies that `actual` is byte-for-byte identical to [`expected_config`] for `final_place` over
/// a clean `git init --template=` `[core]` header (used on recovery when `from_init` is not in memory).
pub(crate) fn verify_config_bytes(actual: &[u8], final_place: &Path) -> Result<(), String> {
    if actual.contains(&0) {
        return Err("config 包含空字节".to_string());
    }
    let text = std::str::from_utf8(actual).map_err(|e| format!("config 不是有效 UTF-8：{e}"))?;
    if text.contains('\r') {
        return Err("config 包含非法回车符".to_string());
    }
    // Extract the leading `[core]` header produced by `git init --template=` (everything before
    // the second `[core]` section emitted by `mirror_config::with_settings`).
    let mut lines = text.lines();
    let Some(first) = lines.next() else {
        return Err("config 为空".to_string());
    };
    if first.trim() != "[core]" {
        return Err(format!("config 起始节名不是 [core]：{first}"));
    }
    let mut init_header = String::from("[core]\n");
    let mut saw_second_core = false;
    for line in lines {
        if line.trim() == "[core]" {
            saw_second_core = true;
            break;
        }
        if line.trim_start().starts_with('[') {
            return Err(format!("config 在初始 [core] 节中出现非法节名：{line}"));
        }
        let trimmed = line.trim_matches(|c| c == ' ' || c == '\t');
        if trimmed.is_empty() {
            continue;
        }
        let Some((k_raw, v_raw)) = trimmed.split_once('=') else {
            return Err(format!("config 初始行缺少 =：{line}"));
        };
        let key = k_raw.trim().to_ascii_lowercase();
        let val = v_raw.trim();
        let ok = match key.as_str() {
            "repositoryformatversion" => val == "0",
            "bare" => val.eq_ignore_ascii_case("false"),
            "filemode" | "logallrefupdates" | "symlinks" | "ignorecase" => {
                val.eq_ignore_ascii_case("true") || val.eq_ignore_ascii_case("false")
            }
            _ => return Err(format!("config 初始 [core] 节包含白名单外的键：{key}")),
        };
        if !ok {
            return Err(format!("config 初始键 core.{key} 的值不合规：{val}"));
        }
        init_header.push_str(line);
        init_header.push('\n');
    }
    if !saw_second_core {
        return Err("config 缺少程序写入的固定配置段".to_string());
    }
    let expected = expected_config(&init_header, final_place);
    if actual == expected.as_bytes() {
        Ok(())
    } else {
        Err("config 字节内容与 mirror::expected_config 生成的期望值不一致".to_string())
    }
}

/// Writes the settings, `info/attributes`, `info/exclude`, the empty hooks folder and the empty lists
/// of a fresh repository at `repo`, which will live at `final_place`. Returns the exact bytes written
/// to `.git/config` and `.git/info/exclude`.
async fn configure(area: &Area, repo: &Path, final_place: &Path, options: &ScanOptions<'_>) -> Result<(Vec<u8>, Vec<u8>), MirrorError> {
    let hooks = final_place.join(".git").join(NO_HOOKS);
    let hooks_text = hooks.to_string_lossy();
    let mut settings: Vec<(&str, &str)> = FIXED_CONFIG.to_vec();
    settings.push(("core.hookspath", &hooks_text));
    let lists = own_lists(final_place).map(|(key, file)| (key, file.to_string_lossy().into_owned()));
    settings.extend(lists.iter().map(|(key, place)| (*key, place.as_str())));
    if cfg!(windows) {
        settings.push(("core.filemode", "false"));
    }
    let config_bytes = record_settings(area, repo, &settings).await?;
    let info = repo.join(".git").join("info");
    area.make_dir(&info)?;
    area.make_dir(&repo.join(".git").join(NO_HOOKS))?;
    for (_, file) in own_lists(repo) {
        area.put(&file, b"")?;
    }
    area.put(&info.join("attributes"), ATTRIBUTES.as_bytes())?;
    let exclude = exclude_text(options);
    area.put(&info.join("exclude"), exclude.as_bytes())?;
    Ok((config_bytes, exclude.into_bytes()))
}

/// `.git/info/exclude`: the default list without the rules the user switched off, then the user's
/// own rules (design 4.4), so a member's new `node_modules/` is not recorded.
pub fn exclude_text(options: &ScanOptions<'_>) -> String {
    let mut out = String::from("# Written by AgentOffice: the default ignore list, then the user's own rules.\n");
    for rule in scan::DEFAULT_RULES.iter().filter(|r| !options.disabled_rules.iter().any(|d| d == *r)) {
        out.push_str(rule);
        out.push('\n');
    }
    for rule in options.user_rules {
        out.push_str(rule);
        out.push('\n');
    }
    out
}

fn scan_and_admit(
    area: &Area,
    options: &ScanOptions<'_>,
    source: &dyn Source,
    approval: Option<&UserApproval>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Phase, u64, u64),
) -> Result<ScanReport, MirrorError> {
    let report = scan::scan(&area.root, options, source, cancel, &mut |f, b| progress(Phase::Scanning, f, b)).map_err(|e| match e {
        ScanError::Cancelled => MirrorError::Cancelled,
        e => MirrorError::Scan(e),
    })?;
    match scan::admit(&report, approval) {
        Admission::Import => {
            progress(Phase::Copying, 0, 0);
            Ok(report)
        }
        Admission::AskUser => Err(MirrorError::NeedsApproval(Box::new(report))),
        Admission::Refuse => Err(MirrorError::Refused(Box::new(report))),
    }
}

struct Copying {
    copied: u64,
    bytes: u64,
    placed: BTreeSet<String>,
    skipped: Vec<Skipped>,
}

#[allow(clippy::too_many_arguments)]
fn copy_all(
    area: &Area,
    repo: &Path,
    max: u64,
    files: &[&Entry],
    unchanged: &dyn Fn(&Entry, &Path) -> bool,
    source: &dyn Source,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Phase, u64, u64),
) -> Result<Copying, MirrorError> {
    let tmp_dir = repo.join(".git");
    let mut done = Copying { copied: 0, bytes: 0, placed: BTreeSet::new(), skipped: Vec::new() };
    for entry in files {
        if cancel.load(Ordering::Relaxed) {
            return Err(MirrorError::Cancelled);
        }
        let dest = under(repo, &entry.rel);
        if unchanged(entry, &dest) {
            continue;
        }
        match copy_one(area, source, max, &under(&area.root, &entry.rel), &tmp_dir, &dest)? {
            Copied::Done(n) => {
                source.copied(&entry.rel).map_err(|e| io_error("保存文件", e))?;
                done.copied += 1;
                done.bytes += n;
                done.placed.insert(entry.rel.clone());
                if done.copied.is_multiple_of(scan::PROGRESS_EVERY) {
                    progress(Phase::Copying, done.copied, done.bytes);
                }
            }
            Copied::Skipped(reason) => done.skipped.push(Skipped { rel: entry.rel.clone(), reason }),
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(MirrorError::Cancelled);
    }
    progress(Phase::Copying, done.copied, done.bytes);
    Ok(done)
}

/// Extracts `(data_dir, project_id)` when `area.base()` has the standard `<data_dir>/local/<12-hex-id>` layout.
fn project_lock_owner(area: &Area) -> Option<(&Path, &str)> {
    let base = area.base();
    let id = base.file_name()?.to_str()?;
    let valid_id = id.len() == 12 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !valid_id {
        return None;
    }
    let local_dir = base.parent()?;
    if local_dir.file_name()?.to_str()? != "local" {
        return None;
    }
    let data_dir = local_dir.parent()?;
    Some((data_dir, id))
}

/// Defense-in-depth write guard at `mirror::import` and `mirror::sync`: refuses if any reader
/// (in this process or another) or supervisor CLI is currently reading the internal copy.
fn ensure_no_readers(area: &Area) -> Result<Option<work::NoReadersGuard>, MirrorError> {
    let Some((data_dir, id)) = project_lock_owner(area) else {
        return Ok(None);
    };
    // First: while this process keeps everyone out, whoever is in the table of readers only tries to get in (or is on the
    // way out). That must not stop the writer in the middle of its work.
    if work::holds_no_readers(data_dir, id) {
        return Ok(None);
    }
    if work::has_local_readers(data_dir, id) {
        let who = work::describe_local_readers(data_dir, id).map_or_else(|| "有程序正在读取程序里保存的那一份".to_string(), |r| r.who());
        return Err(MirrorError::Blocked(format!("{who}，现在不能更新程序里保存的那一份。请等它结束后再试。")));
    }
    let Some(no_readers) = lock::no_readers(data_dir, id).map_err(|e| io_error("核对有没有程序正在读取内部副本", e))? else {
        return Err(MirrorError::Blocked("另一个进程正在读取程序里保存的那一份，现在不能更新。请等它结束后再试。".into()));
    };
    let Some(no_cli) = lock::try_no_cli(data_dir, id).map_err(|e| io_error("核对有没有主控命令行正在读取内部副本", e))?
    else {
        return Err(MirrorError::Blocked("主控命令行正在读取程序里保存的那一份，现在不能更新。请等它结束后再试。".into()));
    };
    Ok(Some(work::NoReadersGuard::of_step(data_dir, id, no_readers, no_cli)))
}

/// First import of the user's folder: scan, check the user's approval (`scan::admit`), build the
/// mirror in `<base>/mirror.partial-<random>`, record one commit on `main`, then move it to
/// `<base>/mirror`. On any error the partial folder is removed and nothing is left behind.
pub async fn import(
    area: &Area,
    options: &ScanOptions<'_>,
    source: &dyn Source,
    approval: Option<&UserApproval>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Phase, u64, u64),
) -> Result<Outcome, MirrorError> {
    let _no_readers = ensure_no_readers(area)?;
    let report = scan_and_admit(area, options, source, approval, cancel, progress)?;
    let mirror = area.mirror();
    if is_link(&mirror)? {
        return Err(MirrorError::Linked(mirror));
    }
    if fs::symlink_metadata(&mirror).is_ok() {
        return Err(MirrorError::AlreadyImported);
    }
    area.prepare()?;
    // Leftovers of an import that was killed.
    if let Ok(read) = fs::read_dir(&area.base) {
        for entry in read.flatten() {
            if entry.file_name().to_str().is_some_and(|n| n.starts_with(STAGING_PREFIX)) {
                area.drop_staging(&entry.path())?;
            }
        }
    }
    let staging = area.base.join(format!("{STAGING_PREFIX}{}", crate::util::uuid_prefix(8)));
    area.make_dir(&staging)?;
    let built = build(area, &staging, report, options, source, cancel, progress).await;
    let result = match built {
        Ok(outcome) => area.move_into_place(&staging, &mirror).map(|()| outcome),
        Err(e) => Err(e),
    };
    if result.is_err() {
        // A folder that cannot be removed now is removed by the next import (see above).
        let _ = area.drop_staging(&staging);
    }
    result
}

async fn build(
    area: &Area,
    staging: &Path,
    report: ScanReport,
    options: &ScanOptions<'_>,
    source: &dyn Source,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Phase, u64, u64),
) -> Result<Outcome, MirrorError> {
    run_git(staging, &["init", "--quiet", "--template=", "--object-format=sha1", "--initial-branch=main", "."], SMALL_GIT_LIMIT).await?;
    let _ = configure(area, staging, &area.mirror(), options).await?;
    let (files, mut skipped) = screen(&report.files);
    let copying = copy_all(area, staging, options.single_file_bytes, &files, &|_, _| false, source, cancel, progress)?;
    skipped.extend(copying.skipped);
    progress(Phase::Recording, copying.copied, copying.bytes);
    git(staging, &["add", "--all", "--force", "--", "."], IMPORT_GIT_LIMIT).await?;
    git(staging, &["commit", "--quiet", "--no-verify", "--allow-empty", "-m", "导入本地文件夹"], IMPORT_GIT_LIMIT).await?;
    verify(staging, &copying.placed, IMPORT_GIT_LIMIT).await?;
    skipped.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(Outcome {
        head: head(staging).await?,
        committed: true,
        copied: copying.copied,
        copied_bytes: copying.bytes,
        deleted: 0,
        skipped,
        kept: Vec::new(),
        repaired: false,
        report,
    })
}

/// Puts the mirror back at `commit` with nothing else in its working tree. What is only there is put aside first; when
/// that cannot be done, the mirror stays as it is.
async fn restore(area: &Area, mirror: &Path, commit: &str) -> Result<(), MirrorError> {
    restore_with(area, mirror, commit, &scan::Native, Known::Nothing).await
}

async fn restore_with<S: Source + ?Sized>(
    area: &Area,
    mirror: &Path,
    commit: &str,
    source: &S,
    known: Known<'_>,
) -> Result<(), MirrorError> {
    area.free_of_links()?;
    aside::clear_the_way(area, mirror, commit, source, known).await?;
    area.discard_copy_tmps(&mirror.join(".git"))?;
    git(mirror, &["reset", "--quiet", "--hard", commit], SYNC_GIT_LIMIT).await?;
    git(mirror, &["clean", "--quiet", "-ffdx"], SYNC_GIT_LIMIT).await?;
    Ok(())
}

/// Whether [`sync`] would refuse before it copies anything, for a run that starts on a copy somebody reads: the same
/// looks, in the same order, and nothing is changed.
pub fn may_sync(
    area: &Area,
    options: &ScanOptions<'_>,
    source: &dyn Source,
    approval: Option<&UserApproval>,
    cancel: &AtomicBool,
) -> Result<(), MirrorError> {
    area.has_no_bad_links()?;
    scan_and_admit(area, options, source, approval, cancel, &mut |_, _, _| {}).map(drop)
}

/// Brings the mirror up to date with the user's folder: scan, check the approval, delete what is
/// gone, copy what changed (size or modification time differs from the mirror's file), and commit
/// when anything changed. Files that cannot be read now keep their last content. On any error the
/// mirror is reset to the commit it had.
pub async fn sync(
    area: &Area,
    options: &ScanOptions<'_>,
    source: &dyn Source,
    approval: Option<&UserApproval>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Phase, u64, u64),
) -> Result<Outcome, MirrorError> {
    let _no_readers = ensure_no_readers(area)?;
    let mirror = area.mirror();
    if is_link(&mirror)? {
        return Err(MirrorError::Linked(mirror));
    }
    if !mirror.join(".git").is_dir() {
        return Err(MirrorError::NotImported);
    }
    // First: a link in the place of one of our own files is taken out here, and is no reason to give up.
    empty_lists(area)?;
    area.free_of_links()?;
    // Before the first look: what the user's list hides would be found only after it was added.
    only_own_lists(area).await?;
    let repaired = !aside::differing(&mirror).await?.is_empty();
    if repaired {
        restore_with(area, &mirror, "HEAD", source, Known::Nothing).await?;
    }
    let report = scan_and_admit(area, options, source, approval, cancel, progress)?;
    // The rules may have changed since the import (L4: `PATCH /api/local-projects/{id}`).
    area.put(&mirror.join(".git").join("info").join("exclude"), exclude_text(options).as_bytes())?;
    let before = head(&mirror).await?;
    match update(area, &mirror, report, options, source, cancel, progress).await {
        Ok(mut outcome) => {
            outcome.repaired = repaired;
            Ok(outcome)
        }
        Err(e) => {
            // When even the reset fails, the next sync finds the mirror unclean and resets it first.
            if let Err(why) = restore_with(area, &mirror, &before, source, Known::Placed).await {
                logging::warn("LOCAL", "内部副本没有退回更新之前的样子，下次更新前会再试", json!({ "error": why.to_string() }));
            }
            Err(e)
        }
    }
}

/// `rel` and the folders it is in, by their names with `/`.
fn with_folders(rel: &str) -> impl Iterator<Item = &str> {
    rel.match_indices('/').map(|(at, _)| &rel[..at]).chain([rel])
}

/// A name in `gone` (or of a folder on the way to it) is still wanted, spelled in another case.
fn respelled(gone: &[&str], wanted: &BTreeSet<&str>) -> bool {
    let names: BTreeMap<String, &str> = wanted.iter().flat_map(|rel| with_folders(rel)).map(|name| (name.to_lowercase(), name)).collect();
    gone.iter().flat_map(|rel| with_folders(rel)).any(|name| names.get(&name.to_lowercase()).is_some_and(|now| *now != name))
}

/// Takes `names` out of git's index, for what `git add --all` would get wrong: a name that changed only
/// its case (on a disk that ignores case it finds the file under the old name and keeps that), and new
/// content with the size and the second of the old one (it compares no more, and calls it unchanged).
async fn unrecord(mirror: &Path, names: &[&str]) -> Result<(), MirrorError> {
    let mut left = names;
    while !left.is_empty() {
        let mut length = 0;
        let fits = left.iter().take_while(|name| {
            length += name.len() + 3;
            length <= NAMES_PER_COMMAND
        });
        let (now, later) = left.split_at(fits.count().max(1));
        let mut args = vec!["update-index", "--force-remove", "--"];
        args.extend_from_slice(now);
        git(mirror, &args, SYNC_GIT_LIMIT).await?;
        left = later;
    }
    Ok(())
}

async fn update(
    area: &Area,
    mirror: &Path,
    report: ScanReport,
    options: &ScanOptions<'_>,
    source: &dyn Source,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Phase, u64, u64),
) -> Result<Outcome, MirrorError> {
    let tracked = recorded(mirror, SYNC_GIT_LIMIT).await?;
    let (files, mut skipped) = screen(&report.files);
    let wanted: BTreeSet<&str> = files.iter().map(|e| e.rel.as_str()).collect();
    // Present in the folder but not readable now: the mirror keeps the last content.
    let unreadable: Vec<String> = report.unreadable.iter().map(|s| s.rel.clone()).chain(report.cloud_only.iter().cloned()).collect();
    let held = |rel: &str| unreadable.iter().any(|u| u == rel || (u.ends_with('/') && rel.starts_with(u.as_str())));
    let mut kept = Vec::new();
    let mut gone: Vec<&str> = Vec::new();
    let mut expected = tracked.clone();
    for rel in &tracked {
        if wanted.contains(rel.as_str()) {
            continue;
        }
        if held(rel) {
            kept.push(rel.clone());
            continue;
        }
        area.delete(&under(mirror, rel), mirror)?;
        expected.remove(rel);
        gone.push(rel);
    }
    if respelled(&gone, &wanted) {
        unrecord(mirror, &gone).await?;
    }
    let same = |entry: &Entry, dest: &Path| {
        fs::symlink_metadata(dest).is_ok_and(|m| m.is_file() && m.len() == entry.len && m.modified().ok() == entry.modified)
    };
    let copying = copy_all(area, mirror, options.single_file_bytes, &files, &same, source, cancel, progress)?;
    for skip in &copying.skipped {
        if tracked.contains(&skip.rel) {
            kept.push(skip.rel.clone());
        }
    }
    skipped.extend(copying.skipped);
    progress(Phase::Recording, copying.copied, copying.bytes);
    let replaced: Vec<&str> = copying.placed.intersection(&tracked).map(String::as_str).collect();
    unrecord(mirror, &replaced).await?;
    git(mirror, &["add", "--all", "--force", "--", "."], SYNC_GIT_LIMIT).await?;
    let changed = !git(mirror, &["--no-optional-locks", "status", "--porcelain=v1", "-z"], SYNC_GIT_LIMIT).await?.is_empty();
    if changed {
        git(mirror, &["commit", "--quiet", "--no-verify", "-m", "同步本地文件夹"], SYNC_GIT_LIMIT).await?;
    }
    expected.extend(copying.placed);
    verify(mirror, &expected, SYNC_GIT_LIMIT).await?;
    skipped.sort_by(|a, b| a.rel.cmp(&b.rel));
    kept.sort();
    kept.dedup();
    Ok(Outcome {
        head: head(mirror).await?,
        committed: changed,
        copied: copying.copied,
        copied_bytes: copying.bytes,
        deleted: gone.len() as u64,
        skipped,
        kept,
        repaired: false,
        report,
    })
}

pub mod aside;
pub mod out;
mod purge_build;
pub(crate) use purge_build::{add_detached_worktree, build_for_purge, remove_worktree};

#[cfg(test)]
#[path = "mirror_config_tests.rs"]
mod config_tests;
#[cfg(test)]
#[path = "mirror_ignores_tests.rs"]
mod ignores_tests;
#[cfg(test)]
#[path = "mirror_tests.rs"]
mod tests;
