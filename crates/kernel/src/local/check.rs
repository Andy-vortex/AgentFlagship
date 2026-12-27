//! What the user is told before a copy is deleted, the same for a project they remove and for a copy no project uses any
//! more. It is found on the disk at that moment. Whatever cannot be found out counts as something and is said to be
//! that; nothing found is said as "nothing was found", never as "there is nothing".
//!
//! The digest is of all of it, with complete lists and what tells one state of a file from the next, so that a yes holds
//! for what was shown and for nothing else. It has no path of the copy in it, which has another name while it is
//! looked through for the last time.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::away::{self, Whereabouts};
use super::publish::{HISTORY, JOURNAL, REPLACED, blocking};
use super::registry::LocalProject;
use super::strays::{self, Seen, Tree};
use super::{cleanup, mirror, unmerged, work};
use crate::db::Db;
use crate::error::ApiResult;
use crate::orchestrator::recovery;
use crate::util;

/// Names in a sentence; the digest and the count are of all.
const NAMED: usize = 5;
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
    /// There is not even the beginning of a copy.
    pub is_nothing: bool,
}

impl Check {
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// The sentences that go with the list.
    pub fn about(&self) -> Vec<String> {
        let mut said = Vec::new();
        if self.found.is_empty() {
            said.push("没有查到只在这一份里才有的东西。".to_string());
        }
        let last = format!("这可能是这些文件的最后一份：里面有 {} 个文件，存在 {}。", self.files, self.path.display());
        said.push(match &self.folder {
            Some(Whereabouts::There) => "你自己的文件夹还在原来的位置，这次删除不会动它。".to_string(),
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

    fn sum(mut self, everything: &str) -> Check {
        let mut hash = Sha256::new();
        let mut add = |text: &str| {
            hash.update((text.len() as u64).to_le_bytes());
            hash.update(text.as_bytes());
        };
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

/// Looks through the copy `id`, whose folder is at `base` now. `project`: the one it belongs to.
pub(super) async fn look(db: &Db, id: &str, base: &Path, project: Option<&LocalProject>) -> Check {
    let mut found = Vec::new();
    let folder = match project {
        Some(project) => {
            match work::undecided_in(db, project).await {
                Ok(goals) if goals.is_empty() => {}
                Ok(goals) => {
                    let seen: Vec<Seen> = goals.into_iter().map(|name| Seen { name, stamp: String::new() }).collect();
                    let text = format!("有 {} 轮任务在等你决定，成果还没有写回你的文件夹：{}", seen.len(), some(&seen));
                    found.push(Found::of("undecided", text, seen));
                }
                Err(error) => found.push(Found::unknown("有没有任务的成果还没写回", error)),
            }
            Some(away::look(&project.root_path).await)
        }
        None => {
            let id = id.to_string();
            match db.call(move |conn| wanted(conn, &id)).await {
                Ok(more) => found.extend(more),
                Err(error) => found.push(Found::unknown("程序里还有没有记录提到它", error.message)),
            }
            None
        }
    };
    let mirror = base.join(mirror::MIRROR_DIR);
    let at = base.to_path_buf();
    let kept =
        blocking(move || beside(&at)).await.unwrap_or_else(|error| Beside { found: vec![unread(error)], is_nothing: false, mirror: true });
    found.extend(kept.found);
    let mut files = 0;
    if kept.mirror {
        let at = mirror.clone();
        let stands = blocking(move || unmerged::stands(&at)).await.unwrap_or_else(Err);
        let tree = match stands {
            Ok(()) => {
                found.extend(unmerged::look(&mirror).await);
                unmerged::tree(&mirror.join(".git"), unmerged::BASE).await
            }
            Err(error) => {
                found.push(Found::unknown("里面有没有没写回的成果（里面没有能问的 git 仓库）", error.clone()));
                Err(error)
            }
        };
        let known = tree.is_ok();
        let tree = tree.unwrap_or_else(|error| {
            found.push(Found::unknown("主线上有哪些文件", error));
            Tree::new()
        });
        let (at, main) = (mirror.clone(), tree.clone());
        match blocking(move || strays::look(&at, &main)).await {
            Ok(strays) => {
                files = strays.count;
                found.extend(said_of(strays, known));
            }
            Err(error) => found.push(unread(error)),
        }
        if let (Some(project), Some(Whereabouts::There)) = (project, &folder) {
            found.extend(not_in_folder(&project.root_path, tree).await);
        }
    }
    let at = base.to_path_buf();
    let (bytes, everything) = blocking(move || (cleanup::size(&at).ok(), strays::all(&at))).await.unwrap_or((None, Ok(vec![])));
    let everything = everything.map_or_else(|error| error.to_string(), |all| strays::digest(&all));
    let check = Check { path: base.to_path_buf(), found, files, bytes, folder, digest: String::new(), is_nothing: kept.is_nothing };
    check.sum(&everything)
}

fn unread(error: impl ToString) -> Found {
    Found::unknown("里面的全部内容（有的地方读不了）", error.to_string())
}

fn said_of(strays: strays::Strays, known: bool) -> Vec<Found> {
    let mut found = Vec::new();
    if !strays.files.is_empty() && known {
        let text = format!("有 {} 个文件和主线上记录的不一样，或者没有记录过：{}", strays.files.len(), some(&strays.files));
        found.push(Found::of("files", text, strays.files));
    }
    if !strays.repositories.is_empty() {
        let text = format!(
            "里面还有 {} 个单独的 git 仓库，它们自己的提交和暂存没有逐个查：{}",
            strays.repositories.len(),
            some(&strays.repositories)
        );
        found.push(Found::of("innerRepository", text, strays.repositories));
    }
    if !strays.unsure.is_empty() {
        let detail = strays.unsure.iter().take(50).map(|one| format!("{}: {}", one.name, one.stamp)).collect::<Vec<_>>().join("\n");
        let text = format!("有 {} 处内容读不了，只能当作有别处没有的东西：{}", strays.unsure.len(), some(&strays.unsure));
        found.push(Found::of(UNKNOWN, text, strays.unsure).with(detail));
    }
    found
}

/// Files of the copy that are not in the user's folder any more, while the folder itself is there.
async fn not_in_folder(root: &Path, tree: Tree) -> Option<Found> {
    let root = root.to_path_buf();
    let what = "你自己的文件夹里是不是还有这些文件";
    let missing = blocking(move || -> std::io::Result<Vec<Seen>> {
        let mut missing = Vec::new();
        for (name, stamp) in tree {
            match std::fs::symlink_metadata(root.join(&name)) {
                Ok(_) => {}
                Err(e) if super::journal::is_absent(&e) => missing.push(Seen { name, stamp }),
                Err(e) => return Err(e),
            }
        }
        Ok(missing)
    });
    match tokio::time::timeout(PATIENCE, missing).await {
        Ok(Ok(Ok(missing))) if missing.is_empty() => None,
        Ok(Ok(Ok(missing))) => {
            let text = format!("有 {} 个文件在你自己的文件夹里已经找不到了，这一份里还有：{}", missing.len(), some(&missing));
            Some(Found::of("notInFolder", text, missing))
        }
        Ok(Ok(Err(error))) => Some(Found::unknown(what, error.to_string())),
        Ok(Err(error)) => Some(Found::unknown(what, error)),
        Err(_) => Some(Found::unknown(what, "the folder did not answer in time")),
    }
}

struct Beside {
    found: Vec<Found>,
    is_nothing: bool,
    /// Something stands where the repository belongs.
    mirror: bool,
}

/// What is next to the repository: what write-backs kept for the user, and what this program did not put there.
fn beside(base: &Path) -> Beside {
    let (mut found, mut is_nothing, mut mirror) = (Vec::new(), true, false);
    let entries = match cleanup::entries(base) {
        Ok(mut entries) => {
            entries.sort();
            entries
        }
        Err(error) => return Beside { found: vec![unread(error)], is_nothing: false, mirror: false },
    };
    let (mut kept, mut foreign) = (Vec::new(), Vec::new());
    for (name, path) in entries {
        if NOTHING.contains(&name.as_str()) && !path.is_dir() {
            continue;
        }
        if name == mirror::MIRROR_DIR {
            (is_nothing, mirror) = (false, true);
            continue;
        }
        let inside = match strays::all(&path) {
            Ok(inside) => inside,
            Err(error) => {
                is_nothing = false;
                found.push(unread(format!("{name}: {error}")));
                continue;
            }
        };
        let ours = [JOURNAL, HISTORY, REPLACED].contains(&name.as_str()) || name.starts_with(mirror::STAGING_PREFIX);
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
    Beside { found, is_nothing, mirror }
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
