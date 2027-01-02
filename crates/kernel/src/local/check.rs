//! What the user is told before a copy is deleted, the same for a project they remove and for a copy no project uses any
//! more. It is found on the disk at that moment. Whatever cannot be found out counts as something and is said to be
//! that; nothing found is said as "nothing was found", never as "there is nothing". Where git cannot say what is on
//! `main`, the files that are there are still named.
//!
//! The digest is of all of it, with complete lists and what tells one state of a file from the next, so that a yes holds
//! for what was shown and for nothing else: the copy it was asked about, by its name and its place, is part of it, so
//! that the yes to one copy is none to another with the same files. So is the start of this kernel: a yes to a deletion
//! that a kernel did not live to begin is none to the next one, which asks again.
//!
//! A yes holds because nothing changed since. Where that cannot be told — because something cannot be read, or because
//! git gave no answer at all (timed out, stopped, missing, could not run) — there is none (`Check::blocked`). What only
//! a damaged repository makes git itself refuse (`Ended::Exited`) is another thing: it is told, and the user may agree,
//! since every file was looked at all the same.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::away::{self, Whereabouts};
use super::cleanup::{self, Name};
use super::publish::{HISTORY, JOURNAL, REPLACED, blocking};
use super::registry::LocalProject;
use super::removal::{self, Why};
use super::strays::{self, Seen, Tree};
use super::watch::Watch;
use super::writeback::{is_leftover_journal_dir, is_sound};
use super::{files, journal, lost, mirror, registry, unmerged, work};
use crate::db::Db;
use crate::error::ApiResult;
use crate::orchestrator::recovery;
use crate::worktree::Ended;
use crate::{repo, util};

/// Names in a sentence; the digest and the count are of all.
const NAMED: usize = 5;
/// Names in the detail of a finding that nothing else can tell more of.
const LISTED: usize = 200;
/// Of this start alone.
static THIS_START: LazyLock<[u8; 16]> = LazyLock::new(util::random_bytes);
/// For asking the user's folder about every file; a network drive can take minutes to say that it is gone.
const PATIENCE: Duration = Duration::from_secs(20);
/// What an import that never began leaves, and what the system itself puts into folders.
const NOTHING: [&str; 5] = ["report.json", "report.json.tmp", ".DS_Store", "Thumbs.db", "desktop.ini"];

/// One thing that may be nowhere else, for the user.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Found {
    pub kind: String,
    /// Complete by itself: how many, and the first few names.
    pub text: String,
    /// Long paths, ids and what git said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// All of them, for the digest.
    #[serde(skip)]
    seen: Vec<Seen>,
}

const UNKNOWN: &str = "unknown";

impl Found {
    pub fn new(kind: &str, text: String) -> Found {
        Found::of(kind, text, Vec::new())
    }

    pub fn of(kind: &str, text: String, seen: Vec<Seen>) -> Found {
        Found { kind: kind.into(), text, detail: None, seen }
    }

    /// `what` could not be found out, as `error` says.
    pub fn unknown(what: &str, error: impl Into<String>) -> Found {
        Found::new(UNKNOWN, format!("没能查清{what}，只能当作里面有东西")).with(error)
    }

    pub fn with(mut self, detail: impl Into<String>) -> Found {
        self.detail = Some(detail.into());
        self
    }
}

/// The first names of a list, and how many there are when that is not all.
pub(super) fn some(seen: &[Seen]) -> String {
    let names: Vec<&str> = seen.iter().take(NAMED).map(|one| one.name.as_str()).collect();
    let more = if seen.len() > NAMED { format!(" 等 {} 个", seen.len()) } else { String::new() };
    format!("{}{more}", names.join("、"))
}

#[derive(Debug, Clone)]
pub(super) struct Check {
    pub path: PathBuf,
    pub found: Vec<Found>,
    /// The files members work on, and what the whole copy takes.
    pub files: u64,
    pub bytes: Option<u64>,
    /// Where the user's folder is; `None` when no project says which one it was.
    pub folder: Option<Whereabouts>,
    digest: String,
    /// What keeps anyone from telling later whether something changed.
    blocked: Vec<Blocked>,
    /// All files in it, those of git too.
    pub whole: u64,
    /// There is not even the beginning of a copy.
    pub is_nothing: bool,
    /// What a deletion that was stopped in the middle has left.
    pub is_rest: bool,
    /// See [`has_unread`].
    unread: bool,
}

/// Something that could not be looked at: what it is, for the user, where, and what the system or git said.
#[derive(Debug, Clone, PartialEq)]
struct Blocked {
    what: &'static str,
    at: String,
    error: String,
    git_ended: Option<Ended>,
}

fn blocked(what: &'static str, at: &Path, unsure: &[Seen]) -> Vec<Blocked> {
    let full = |name: &str| if ["", "."].contains(&name) { at.to_path_buf() } else { at.join(name) };
    unsure
        .iter()
        .map(|one| Blocked { what, at: full(&one.name).to_string_lossy().into_owned(), error: one.stamp.clone(), git_ended: None })
        .collect()
}

const FILES: &str = "这一份里的每个文件";
const OWN_FOLDER: &str = "你自己的文件夹里是不是还有这些文件";
const UNDECIDED: &str = "有没有任务的成果还没写回";
const UNFINISHED_UNDO: &str = "有没有没做完的撤销";
const RECORDS: &str = "程序里还有没有记录提到它";

/// The copy that is looked through: under the name the user was asked about it, and under the one it has now.
#[derive(Clone, Copy)]
pub(super) struct Place<'a> {
    pub data_dir: &'a Path,
    pub asked: &'a Name,
    pub now: &'a Name,
}

impl<'a> Place<'a> {
    pub fn of(data_dir: &'a Path, name: &'a Name) -> Place<'a> {
        Place { data_dir, asked: name, now: name }
    }
}

impl Check {
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// Why nobody can say that the copy is still what the user saw: then it is not deleted, whatever they agree to.
    pub fn blocked(&self) -> Option<Why> {
        let first = self.blocked.first()?;
        let more = if self.blocked.len() > 1 { format!("（一共 {} 处）", self.blocked.len()) } else { String::new() };
        let detail: Vec<String> = self.blocked.iter().take(50).map(|one| format!("{}: {}", one.at, one.error)).collect();
        let said = if let Some(ended) = first.git_ended {
            let tail = match ended {
                Ended::TimedOut | Ended::Stopped => "请稍后再试",
                Ended::Missing => "请先在这台电脑上装好 git 后再试",
                Ended::Broken | Ended::Unsure | Ended::Exited | Ended::Lost | Ended::Unsound => "请先检查 git 能不能正常运行后再试",
            };
            format!("没能核对{}（{}）{more}。核对不了就不删，{tail}", first.what, first.at)
        } else {
            format!("没能核对{}，读不了 {}{more}。核对不了就不删，请先让它能读", first.what, first.at)
        };
        Some(Why::new(said, detail.join("\n")))
    }

    /// The sentences that go with the list.
    pub fn about(&self) -> Vec<String> {
        let mut said = Vec::new();
        if self.is_rest {
            said.push("这一份你以前确认过删除，但没删完就停下了，有一部分已经删掉。这里说的是剩下的，要删得重新确认。".to_string());
        }
        if self.found.is_empty() {
            said.push("没有查到只在这一份里才有的东西。".to_string());
        }
        let last = format!("这可能是这些文件的最后一份：里面有 {} 个文件，存在 {}。", self.files, self.path.display());
        said.push(match &self.folder {
            Some(Whereabouts::There) if self.unread => {
                "你自己的文件夹还在原来的位置。上一次写回或撤销停在了半路，而且有写回或撤销的记录读不出来：这样的程序不能保证替你恢复，删除后写回之前的内容可能找不回来，需要的请先拷出来；记录读得出来的，你确认删除以后程序会先收拾好。除此之外，这次删除不会动你的文件夹。".to_string()
            }
            Some(Whereabouts::There) if self.found.iter().any(|one| one.kind == "halfway") => {
                "你自己的文件夹还在原来的位置。上一次写回或撤销停在了半路：你确认删除以后，程序会先收拾它，写到一半的写回恢复成写回之前的内容，没做完的撤销接着做完；除此之外，这次删除不会动你的文件夹。".to_string()
            }
            Some(Whereabouts::There) => "你自己的文件夹还在原来的位置，这次删除不会动它。".to_string(),
            Some(Whereabouts::Stranger(why, _)) if self.unread || self.found.iter().any(|one| one.kind == "halfway") => {
                let backup = self
                    .found
                    .iter()
                    .find(|one| one.kind == "halfway")
                    .and_then(|one| one.detail.as_deref())
                    .map(str::to_string)
                    .unwrap_or_else(|| self.path.display().to_string());
                format!(
                    "{}，确认删除以后程序不会去收拾，也不会动现在这个文件夹；原来那个文件夹里写到一半的文件会停在半路。写回之前旧内容的备份只在程序的数据里（{}），移除会把这份备份一起删掉，需要的请先拷出来。{last}",
                    why.words(),
                    backup
                )
            }
            Some(away) => format!("{}{last}", away.json()["message"].as_str().unwrap_or_default()),
            None => format!("程序已经不知道它当初是从哪个文件夹导入的，没法拿它和你的文件夹比。如果那个文件夹已经不在了，{last}"),
        });
        said.push("每个文件以前导入过的旧版本也在这一份里，没有逐个列出来，删除时会一起删掉。".into());
        said
    }

    /// `LocalCopyCheck`. `changed`: the user agreed to something else than this.
    pub fn json(&self, changed: bool) -> Value {
        json!({
            "digest": self.digest,
            "path": self.path.to_string_lossy(),
            "files": self.files,
            "bytes": self.bytes,
            "found": self.found,
            "about": self.about(),
            "folder": self.folder.as_ref().map(Whereabouts::json),
            "changed": changed,
        })
    }

    fn sum(mut self, asked: &Name, everything: &str) -> Check {
        let mut hash = Sha256::new();
        let mut add = |text: &str| {
            hash.update((text.len() as u64).to_le_bytes());
            hash.update(text.as_bytes());
        };
        add(&util::hex(&*THIS_START));
        add(&asked.text());
        add(&self.path.to_string_lossy());
        for one in &self.found {
            add(&one.kind);
            add(&one.text);
            add(&strays::digest(&one.seen));
        }
        add(&self.files.to_string());
        add(&self.folder.as_ref().map_or(Value::Null, Whereabouts::json).to_string());
        // Where something could not be found out, a yes holds only as long as no file changes at all.
        if self.found.iter().any(|one| one.kind == UNKNOWN) {
            add(everything);
        }
        self.digest = util::hex(&hash.finalize());
        self
    }
}

/// Looks through a copy. `project`: the one it belongs to. `None`: the user stopped it.
pub(super) async fn look(db: &Db, place: Place<'_>, project: Option<&LocalProject>, watch: &Arc<Watch>) -> Option<Check> {
    watch.until_stopped(look_through(db, place, project, watch)).await
}

async fn look_through(db: &Db, place: Place<'_>, project: Option<&LocalProject>, watch: &Arc<Watch>) -> Check {
    #[cfg(test)]
    cleanup::moment::reached(place.data_dir, cleanup::moment::Stage::Asked).await;
    let base = place.now.path(place.data_dir);
    let (data, now) = (place.data_dir.to_path_buf(), place.now.clone());
    let is_rest = now.is_going() && matches!(blocking(move || removal::begun(&data, &now.id)).await, Ok(Ok(Some(_))));
    let (mut found, mut stuck) = (Vec::new(), Vec::new());
    let no_answer = |found: &mut Vec<Found>, stuck: &mut Vec<Blocked>, what: &'static str, at: &str, error: String| {
        found.push(Found::unknown(what, error.clone()));
        stuck.push(Blocked { what, at: at.into(), error, git_ended: None });
    };
    let (folder, open_undos) = match project {
        Some(project) => {
            match work::undecided_in(db, project).await {
                Ok(goals) if goals.is_empty() => {}
                Ok(goals) => {
                    let seen: Vec<Seen> = goals.into_iter().map(|name| Seen { name, stamp: String::new() }).collect();
                    let text = format!("有 {} 轮任务在等你决定，成果还没有写回你的文件夹：{}", seen.len(), some(&seen));
                    found.push(Found::of("undecided", text, seen));
                }
                Err(error) => no_answer(&mut found, &mut stuck, UNDECIDED, "程序的数据库", error),
            }
            let open_undos = match open_undos_in(db, project).await {
                Ok(undos) => undos,
                Err(error) => {
                    no_answer(&mut found, &mut stuck, UNFINISHED_UNDO, "程序的数据库", error);
                    Vec::new()
                }
            };
            (Some(away::look_at(project).await), open_undos)
        }
        None => {
            let id = place.now.id.clone();
            match db.call(move |conn| wanted(conn, &id)).await {
                Ok(more) => found.extend(more),
                Err(error) => no_answer(&mut found, &mut stuck, RECORDS, "程序的数据库", error.message),
            }
            (None, Vec::new())
        }
    };
    let mirror = base.join(mirror::MIRROR_DIR);
    let at = base.clone();
    let kept = watch.blocking(move |watch| beside(&at, watch)).await.unwrap_or_else(|error| Beside {
        found: vec![unread(&error)],
        unsure: vec![Seen { name: String::new(), stamp: error }],
        is_nothing: false,
        mirror: true,
        unread: false,
    });
    found.extend(kept.found);
    // The journal of an undo that nobody can read may be out of the way already, and the undo not done all the same.
    if !open_undos.is_empty() && !found.iter().any(|one| one.kind == "halfway") {
        let history = place.asked.path(place.data_dir).join(HISTORY);
        let text = format!(
            "上一次写回或撤销停在了半路，现在没法收拾。被换下来的原来的文件还在“{}”里，请先看一眼，需要的拷出来",
            history.display()
        );
        found.push(Found::of("halfway", text, open_undos).with(history.to_string_lossy()));
    }
    let mut unread_files = kept.unsure;
    let mut files = 0;
    if kept.mirror {
        let at = mirror.clone();
        let stands = blocking(move || unmerged::stands(&at)).await.unwrap_or_else(Err);
        let tree = match stands {
            Ok(()) => {
                let looked = unmerged::look(&mirror, watch).await;
                found.extend(looked.found);
                for (what, command, why) in looked.silent {
                    let (ended, at) = (why.ended, why.told());
                    stuck.push(Blocked { what, at, error: format!("git {command}: {}", why.in_full()), git_ended: Some(ended) });
                }
                unmerged::tree(&mirror.join(".git"), unmerged::BASE).await
            }
            Err(error) => {
                found.push(Found::unknown("里面有没有没写回的成果（里面没有能问的 git 仓库）", error.clone()));
                Err(unmerged::UnmergedError::Other(error))
            }
        };
        let known = tree.is_ok();
        let tree = tree.unwrap_or_else(|error| {
            found.push(Found::unknown("主线上有哪些文件", error.detail()));
            if let unmerged::UnmergedError::Silent { command, why } = error {
                let (ended, at) = (why.ended, why.told());
                stuck.push(Blocked {
                    what: "主线上有哪些文件",
                    at,
                    error: format!("git {command}: {}", why.in_full()),
                    git_ended: Some(ended),
                });
            }
            Tree::new()
        });
        let (at, main) = (mirror.clone(), tree.clone());
        match watch.blocking(move |watch| strays::look(&at, &main, watch)).await {
            Ok(strays) => {
                files = strays.count;
                let inside = |one: &Seen| Seen { name: format!("{}/{}", mirror::MIRROR_DIR, one.name), stamp: one.stamp.clone() };
                unread_files.extend(strays.unsure.iter().map(inside));
                found.extend(said_of(strays, known));
            }
            Err(error) => {
                found.push(unread(&error));
                unread_files.push(Seen { name: mirror::MIRROR_DIR.into(), stamp: error });
            }
        }
        if let (Some(project), Some(Whereabouts::There)) = (project, &folder) {
            match not_in_folder(&project.root_path, tree, watch).await {
                Ok(missing) => found.extend(missing),
                Err((at, error)) => no_answer(&mut found, &mut stuck, OWN_FOLDER, &at, error),
            }
        }
    }
    let at = base.clone();
    // The files members work on, and what is next to the repository, were seen by now.
    let gits = format!("{}/.git/", mirror::MIRROR_DIR);
    let everything = watch.blocking(move |watch| strays::all(&at, Some(watch), |name| name.starts_with(&gits))).await;
    let everything = everything
        .unwrap_or_else(|error| strays::All { unsure: vec![Seen { name: String::new(), stamp: error }], ..strays::All::default() });
    let bytes = everything.unsure.is_empty().then_some(everything.bytes);
    unread_files.extend(everything.unsure);
    unread_files.sort_by(|a, b| a.name.cmp(&b.name));
    unread_files.dedup_by(|a, b| a.name == b.name);
    if !unread_files.is_empty() && found.iter().all(|one| one.kind != UNKNOWN) {
        found.push(unread(&unread_files[0].stamp));
    }
    stuck.extend(blocked(FILES, &base, &unread_files));
    let check = Check {
        path: place.asked.path(place.data_dir),
        found,
        files,
        bytes,
        folder,
        digest: String::new(),
        blocked: stuck,
        whole: everything.files.len() as u64,
        is_nothing: kept.is_nothing,
        is_rest,
        unread: kept.unread,
    };
    check.sum(place.asked, &strays::digest(&everything.files))
}

fn unread(error: &str) -> Found {
    Found::unknown("里面的全部内容（有的地方读不了）", error)
}

fn said_of(strays: strays::Strays, known: bool) -> Vec<Found> {
    let mut found = Vec::new();
    if !strays.files.is_empty() {
        let (many, names) = (strays.files.len(), some(&strays.files));
        found.push(if known {
            Found::of("files", format!("有 {many} 个文件和主线上记录的不一样，或者没有记录过：{names}"), strays.files)
        } else {
            let mut all: Vec<&str> = strays.files.iter().take(LISTED).map(|one| one.name.as_str()).collect();
            let more = format!("……还有 {} 个没有列出", many.saturating_sub(LISTED));
            all.extend((many > LISTED).then_some(more.as_str()));
            let detail = all.join("\n");
            Found::of("files", format!("没法和主线比，里面现在有这些文件：{names}"), strays.files).with(detail)
        });
    }
    if !strays.repositories.is_empty() {
        let text = format!(
            "里面还有 {} 个单独的 git 仓库，它们自己的提交和暂存没有逐个查：{}",
            strays.repositories.len(),
            some(&strays.repositories)
        );
        found.push(Found::of("innerRepository", text, strays.repositories));
    }
    if strays.is_link {
        let text = "放文件的地方是一个指向别处的链接，没有跟过去查。删除时只去掉这个链接，它指向的东西不会动";
        found.push(Found::new(UNKNOWN, text.into()));
    }
    if !strays.unsure.is_empty() {
        let detail = strays.unsure.iter().take(50).map(|one| format!("{}: {}", one.name, one.stamp)).collect::<Vec<_>>().join("\n");
        let text = format!("有 {} 处内容读不了，只能当作有别处没有的东西：{}", strays.unsure.len(), some(&strays.unsure));
        found.push(Found::of(UNKNOWN, text, strays.unsure).with(detail));
    }
    found
}

/// Files of the copy that are not in the user's folder any more, while the folder itself is there. `Err`: where nobody
/// can tell, and why.
async fn not_in_folder(root: &Path, tree: Tree, watch: &Arc<Watch>) -> Result<Option<Found>, (String, String)> {
    let (folder, root) = (root.to_string_lossy().into_owned(), root.to_path_buf());
    let watch = watch.clone();
    // Not through the watch: this reads the user's folder, and a disk that is gone must not hold up a stop.
    let missing = blocking(move || {
        let mut missing = Vec::new();
        for (name, stamp) in tree {
            if watch.is_cancelled() {
                break;
            }
            let path = root.join(&name);
            match std::fs::symlink_metadata(&path) {
                Ok(_) => {}
                Err(e) if super::journal::is_absent(&e) => missing.push(Seen { name, stamp }),
                Err(e) => return Err((path.to_string_lossy().into_owned(), e.to_string())),
            }
        }
        Ok(missing)
    });
    match tokio::time::timeout(PATIENCE, missing).await {
        Ok(Ok(Ok(missing))) if missing.is_empty() => Ok(None),
        Ok(Ok(Ok(missing))) => {
            let text = format!("有 {} 个文件在你自己的文件夹里已经找不到了，这一份里还有：{}", missing.len(), some(&missing));
            Ok(Some(Found::of("notInFolder", text, missing)))
        }
        Ok(Ok(Err(stuck))) => Err(stuck),
        Ok(Err(error)) => Err((folder, error)),
        Err(elapsed) => Err((folder, format!("the folder did not answer in time ({elapsed})"))),
    }
}

struct Beside {
    found: Vec<Found>,
    unsure: Vec<Seen>,
    is_nothing: bool,
    /// Something stands where the repository belongs.
    mirror: bool,
    unread: bool,
}

/// What is next to the repository: what write-backs kept for the user, and what this program did not put there.
fn beside(base: &Path, watch: &Watch) -> Beside {
    let (mut found, mut unsure, mut is_nothing, mut mirror) = (Vec::new(), Vec::new(), true, false);
    let entries = match cleanup::entries(base) {
        Ok(mut entries) => {
            entries.sort();
            entries
        }
        Err(error) => {
            let unsure = vec![Seen { name: String::new(), stamp: error.to_string() }];
            return Beside { found: vec![unread(&error.to_string())], unsure, is_nothing: false, mirror: false, unread: false };
        }
    };
    let (mut kept, mut foreign) = (Vec::new(), Vec::new());
    for (name, path) in entries {
        if (NOTHING.contains(&name.as_str())
            || files::is_report_tmp_name(&name)
            || name == super::killed_locks::FILE
            || super::killed_locks::is_tmp_name(&name))
            && !path.is_dir()
        {
            continue;
        }
        if name == mirror::MIRROR_DIR {
            (is_nothing, mirror) = (false, true);
            continue;
        }
        let inside = strays::contents(&path, watch);
        if let Some(first) = inside.unsure.first() {
            is_nothing = false;
            found.push(unread(&format!("{name}/{}: {}", first.name, first.stamp)));
            let full = |one: Seen| Seen { name: format!("{name}/{}", one.name).trim_end_matches('/').into(), ..one };
            unsure.extend(inside.unsure.into_iter().map(full));
        }
        let inside = inside.files;
        let ours =
            [JOURNAL, HISTORY, REPLACED, mirror::aside::SET_ASIDE].contains(&name.as_str()) || name.starts_with(mirror::STAGING_PREFIX);
        // Empty folders of ours.
        if inside.is_empty() && ours {
            continue;
        }
        is_nothing = false;
        match name.as_str() {
            JOURNAL => {
                let text = "上一次写回或撤销停在了半路，没有收拾完；你的文件夹里被换下来的原来的文件，可能只在这里还有".to_string();
                found.push(Found::of("halfway", text, inside).with(path.to_string_lossy()));
            }
            HISTORY => {
                let runs = cleanup::entries(&path).map_or(0, |runs| runs.len());
                let text = format!("有 {runs} 次写回的记录，里面有写回之前的旧内容；删掉以后，这些写回就不能撤销了");
                kept.extend(inside.iter().filter_map(|one| {
                    // `<id>/rescued/<number>-<name>`
                    let file = one.name.split_once("/rescued/")?.1;
                    Some(Seen { name: file.split_once('-').map_or(file, |(_, name)| name).into(), stamp: one.stamp.clone() })
                }));
                found.push(Found::of("undo", text, inside).with(path.to_string_lossy()));
            }
            REPLACED => kept.extend(inside.into_iter().map(|one| Seen {
                name: one.name.split_once('/').map_or(one.name.clone(), |(_, name)| name.to_string()),
                stamp: one.stamp,
            })),
            mirror::aside::SET_ASIDE => {
                let text = format!("有 {} 个从这一份里挪出来的文件，更新时怕弄丢留在这里的：", inside.len());
                let seen: Vec<Seen> = inside
                    .into_iter()
                    .map(|one| Seen { name: one.name.split_once('/').map_or(one.name.clone(), |(_, name)| name.into()), stamp: one.stamp })
                    .collect();
                found.push(Found::of("setAside", text + &some(&seen), seen).with(path.to_string_lossy()));
            }
            _ if ours => {
                let text = "有一次没做完的导入留下的文件".to_string();
                found.push(Found::of("partial", text, inside).with(path.to_string_lossy()));
            }
            _ => foreign.push(Seen { name, stamp: strays::digest(&inside) }),
        }
    }
    if !kept.is_empty() {
        let text = format!("有写回时替你留下的 {} 个文件，是你自己的版本：{}", kept.len(), some(&kept));
        found.push(Found::of("kept", text, kept).with(base.to_string_lossy()));
    }
    if !foreign.is_empty() {
        found.push(Found::of("foreign", format!("里面有不是本程序放的东西：{}", some(&foreign)), foreign));
    }
    Beside { found, unsure, is_nothing, mirror, unread: has_unread(&base.join(JOURNAL)) }
}

/// Whether a write-back or an undo stopped halfway whose journal cannot be read: nobody can put back what it had done.
/// What `settle` passes over, or clears away as never begun, is not one.
fn has_unread(journals: &Path) -> bool {
    let is_read = |dir: &Path| journal::read(dir).is_ok_and(|journal| is_sound(&journal));
    let unread = |dir: &Path| dir.is_dir() && !is_read(dir) && !is_leftover_journal_dir(dir);
    cleanup::entries(journals).map_or(true, |all| all.iter().any(|(_, dir)| unread(dir)))
}

/// Why the database still wants the copy `id`, which has no project.
fn wanted(conn: &mut Connection, id: &str) -> ApiResult<Vec<Found>> {
    let tx = conn.transaction()?;
    // As text, so that a record nobody can read counts too.
    let mut settings = tx.prepare(
        "SELECT key, value_json FROM app_settings
          WHERE instr(value_json, ?1) > 0 AND key NOT GLOB 'code_index_head:*' ORDER BY key",
    )?;
    let named = settings.query_map([id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
    let (mut found, mut open) = (Vec::new(), Vec::new());
    for setting in named {
        let (key, text) = setting?;
        let over = key.starts_with("orchestration_run:") && serde_json::from_str::<Value>(&text).is_ok_and(|run| is_over(&run));
        if !over {
            open.push(Seen { name: key, stamp: String::new() });
        }
    }
    if !open.is_empty() {
        let detail = open.iter().map(|one| one.name.as_str()).collect::<Vec<_>>().join("\n");
        found.push(Found::of("wanted", format!("程序里还有 {} 条没了结的记录提到它", open.len()), open).with(detail));
    }
    let waiting: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM messages WHERE instr(plan_payload_json, ?1) > 0
           AND (NOT json_valid(plan_payload_json) OR coalesce(json_extract(plan_payload_json, '$.status'), '') NOT IN ('APPROVED', 'CANCELLED')))",
        [id],
        |row| row.get(0),
    )?;
    if waiting {
        found.push(Found::new("wanted", "还有等你批准的方案提到它".into()));
    }
    Ok(found)
}

/// Undos of `project` that stopped in the middle and have not been settled or left as-is (`lost::LEFT`).
async fn open_undos_in(db: &Db, project: &LocalProject) -> Result<Vec<Seen>, String> {
    let mirror = registry::normalize(&project.mirror_path);
    db.call(move |conn| {
        let mut undos = Vec::new();
        for run in repo::list_managed_runs(conn, None)? {
            let here = run["workspace"].as_str().is_some_and(|w| registry::normalize(Path::new(w)) == mirror);
            let undo = &run["writeBack"]["undo"];
            if run["targetKind"] == work::LOCAL_FOLDER && here && undo["state"] == "writing" && undo[lost::LEFT] != true {
                let name = run["runId"].as_str().unwrap_or_default().to_string();
                let stamp = undo["id"].as_str().unwrap_or_default().to_string();
                undos.push(Seen { name, stamp });
            }
        }
        undos.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.stamp.cmp(&b.stamp)));
        Ok(undos)
    })
    .await
    .map_err(|e| e.message)
}

/// A run that nobody works on or waits for, and that has nothing half written.
fn is_over(run: &Value) -> bool {
    const RESTING: [&str; 9] =
        ["PUBLISHED", "ENDED", "NO_CHANGES", "MERGED", "COMPLETED", "BLOCKED", "NEEDS_REWORK", "INTERRUPTED", "REVIEWED"];
    let half = |state: &Value| ["writing", "unfinished"].iter().any(|s| state == s);
    let record = &run["writeBack"];
    RESTING.iter().any(|phase| run["phase"] == *phase)
        && !recovery::undecided(run)
        && !half(&record["state"])
        && !half(&record["undo"]["state"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::NoAnswer;

    fn check_with(blocked: Blocked) -> Check {
        Check {
            path: PathBuf::from("copy"),
            found: Vec::new(),
            files: 0,
            bytes: None,
            folder: None,
            digest: String::new(),
            blocked: vec![blocked],
            whole: 0,
            is_nothing: false,
            is_rest: false,
            unread: false,
        }
    }

    fn git_blocked(why: NoAnswer) -> Why {
        let (ended, at) = (why.ended, why.told());
        let check =
            check_with(Blocked {
                what: "主线上有哪些文件", at, error: format!("git ls-tree: {}", why.in_full()), git_ended: Some(ended)
            });
        check.blocked().expect("git silence must block deletion")
    }

    #[test]
    fn blocked_wording_matches_how_git_ended() {
        let timed_out = git_blocked(NoAnswer::from(Ended::TimedOut)).said;
        assert_eq!(timed_out, "没能核对主线上有哪些文件（git 没有及时回应）。核对不了就不删，请稍后再试");
        assert!(
            !timed_out.contains("没有找到") && !timed_out.contains("装好") && !timed_out.contains("安装") && !timed_out.contains("下载")
        );

        let stopped = git_blocked(NoAnswer::from(Ended::Stopped)).said;
        assert_eq!(stopped, "没能核对主线上有哪些文件（程序正在退出，没有等到 git 的结果）。核对不了就不删，请稍后再试");
        assert!(!stopped.contains("没有找到") && !stopped.contains("装好") && !stopped.contains("安装") && !stopped.contains("下载"));

        let missing = git_blocked(NoAnswer::from(Ended::Missing)).said;
        assert_eq!(missing, "没能核对主线上有哪些文件（电脑上没有找到 git）。核对不了就不删，请先在这台电脑上装好 git 后再试");
        assert!(!missing.contains("请稍后再试"));

        let broken = git_blocked(NoAnswer::from(Ended::Broken)).said;
        assert_eq!(broken, "没能核对主线上有哪些文件（git 没能正常运行）。核对不了就不删，请先检查 git 能不能正常运行后再试");
        assert!(
            !broken.contains("请稍后再试")
                && !broken.contains("没有找到")
                && !broken.contains("装好")
                && !broken.contains("安装")
                && !broken.contains("下载")
        );

        let unsure = git_blocked(NoAnswer { ended: Ended::Unsure, words: "读不了文件夹 /shut".into() }).said;
        assert_eq!(
            unsure,
            "没能核对主线上有哪些文件（没能确认 git 在不在（读不了文件夹 /shut））。核对不了就不删，请先检查 git 能不能正常运行后再试"
        );
        assert!(
            !unsure.contains("请稍后再试")
                && !unsure.contains("没有找到")
                && !unsure.contains("装好")
                && !unsure.contains("安装")
                && !unsure.contains("下载")
        );

        let unreadable = check_with(Blocked { what: FILES, at: "/copy/a".into(), error: "permission denied".into(), git_ended: None })
            .blocked()
            .unwrap()
            .said;
        assert_eq!(unreadable, "没能核对这一份里的每个文件，读不了 /copy/a。核对不了就不删，请先让它能读");
    }
}
