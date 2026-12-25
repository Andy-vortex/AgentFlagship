//! The questions the kernel puts to Git, all of them. One rule: an answer is what a Git that exited with 0
//! printed. Any other end is [`NoAnswer`], whatever it printed and whatever the exit code usually means: a Git
//! that was killed or crashed exits with 1 or 128 too, and says nothing.
//!
//! A "no" (there is none, it is not one) needs more, for Git also exits with 0 when it could not read what it was
//! asked about, and then the "no" is only what is left over. It is an answer when all three are there:
//! 1. the exit code is 0;
//! 2. Git complained of nothing. A line it says of every command in that folder is about the user's settings and
//!    does not count ([`Answers::no`] asks);
//! 3. the output has the sign of the "no" that is in the table.
//!
//! One of them missing is [`NoAnswer`]. A "yes" that is printed stands beside any complaint.
//!
//! | question | the "no" it can give | its sign |
//! |---|---|---|
//! | `place` | in no repository | the disk: no `.git` and no bare repository in the folder nor in any above it, each of which could be looked at |
//! | `place` | no commit yet | `# branch.oid (initial)`, a branch whose name could be read, and no ref of that name |
//! | `common_dir` | in no repository | the disk, as for `place` |
//! | `in_work_tree` | not in a work tree | `false` |
//! | `tip` | no such branch | no line for the name, and `<name> missing` |
//! | `contains` | not below | the count `1` |
//! | `are_commits` | not all are commits | another id, another type or `missing` for one of them |
//! | `object_types` | no such object | `<id> missing` |
//! | `commit_of` | no such commit | `<name>^{commit} missing`, and no ref of that name |
//! | `between` | no commit between | nothing at all |
//! | `work_trees` | not registered | a list that begins with the main work tree, without it |
//! | `status` | nothing to commit | the line of the branch, and nothing after it |
//! | `changed` | no such file | nothing at all |
//! | `gone` | no such file | nothing at all |
//! | `changed_on_the_way` | no such file | nothing at all |
//! | `touched` | no such file | nothing at all |
//! | `indexed` | no such file | nothing at all |
//! | `unstaged` | no such file | nothing at all |
//! | `edited` | no such file | nothing at all |
//! | `untracked` | no such file | nothing at all |
//! | `is_tracked` | not in the index | nothing at all, and `:0:<file> missing` |
//! | `patch` | no difference | nothing at all |
//! | `patch_of` | no difference | nothing at all |
//! | `line_counts` | no such file | nothing at all |
//! | `kinds` | no such file | nothing at all |
//! | `raw_changes` | no difference | nothing at all |
//! | `entry` | nothing at that path | nothing at all, and `<commit>:<file> missing` |
//! | `root` | an empty commit | nothing at all |
//! | `sizes` | an empty commit | nothing at all |
//! | `content` | no such file | as for `entry` |
//! | `setting` | not set | the empty line of `--default` |
//!
//! "Nothing at all" is the only sign Git has for an empty list; there the first two carry it. The others (`top`,
//! `head`, `common_ancestor`, `exclude_file`, `version`) can only say what is there.
//!
//! The fields of a raw result ([`Git`]) are private to `worktree.rs` and this file, so nobody else can read an
//! exit code; `scripts/git-answers.test.mjs` guards what the compiler does not see. `worktree_answers_tests.rs`
//! has every question and every "no" of the table, ends Git in every way there is and has it complain.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use super::{Ended, GIT_TIME_LIMIT, Git, git_env, in_turn, run_git};
use crate::process::Env;

/// Git did not say. `words` is what it printed when it ended with an error of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoAnswer {
    pub ended: Ended,
    pub words: String,
}

impl NoAnswer {
    /// Git's own words in full, or what ended it.
    pub fn in_full(self) -> String {
        match self.ended {
            Ended::Exited if !self.words.is_empty() => self.words,
            _ => self.told(),
        }
    }

    /// For the user, as part of a sentence.
    pub fn told(&self) -> String {
        let words: String = self.words.lines().next().unwrap_or_default().trim().chars().take(200).collect();
        if self.ended == Ended::Exited && !words.is_empty() {
            format!("git 报告了错误（{words}）")
        } else if self.ended == Ended::Unsure && !words.is_empty() {
            format!("{}（{words}）", self.ended.told())
        } else {
            self.ended.told().into()
        }
    }
}

impl std::fmt::Display for NoAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.told())
    }
}

#[cfg(test)]
impl From<Ended> for NoAnswer {
    fn from(ended: Ended) -> NoAnswer {
        NoAnswer { ended, words: String::new() }
    }
}

type Said<T> = Result<T, NoAnswer>;

impl Git {
    /// What it printed, if that is an answer.
    pub fn printed(self) -> Said<String> {
        self.heard().map(|heard| heard.text)
    }

    fn heard(self) -> Said<Heard> {
        let complaint = self.stderr.trim().to_string();
        if self.ok { Ok(Heard { text: self.stdout, complaint }) } else { Err(NoAnswer { ended: self.ended, words: complaint }) }
    }
}

/// What a Git that exited with 0 printed, and what it complained of beside it.
#[derive(Debug, Clone)]
struct Heard {
    text: String,
    complaint: String,
}

/// It exited with 0 and what it printed cannot be read.
fn garbled(printed: &str) -> NoAnswer {
    NoAnswer { ended: Ended::Exited, words: format!("unexpected output: {}", printed.chars().take(80).collect::<String>()) }
}

fn names(printed: &str) -> Vec<String> {
    printed.split('\0').filter(|n| !n.is_empty()).map(str::to_string).collect()
}

fn line(printed: &str) -> &str {
    printed.strip_suffix('\n').map(|s| s.strip_suffix('\r').unwrap_or(s)).unwrap_or(printed)
}

/// An object's id. All zeros is Git's sign for none, and what it prints of a branch whose file holds that.
fn is_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64)
        && text.bytes().any(|b| b != b'0')
        && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Where a folder is in Git.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    /// In no repository: there is none in it nor above it.
    Nowhere,
    /// In a repository, on a branch that has no commit yet.
    Unborn,
    Detached {
        sha: String,
    },
    /// `common`: the common Git folder, as Git prints it.
    Branch {
        common: PathBuf,
        branch: String,
        sha: String,
    },
}

/// A registered work tree.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkTree {
    pub path: String,
    pub head: String,
    /// `None` when it is detached.
    pub branch: Option<String>,
}

/// An entry of a commit.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub mode: String,
    pub kind: String,
    pub id: String,
}

/// `git status --porcelain=v1 -z`, without the line of the branch.
#[derive(Debug, Clone, PartialEq)]
pub struct Status(String);

impl Status {
    pub fn is_clean(&self) -> bool {
        self.0.is_empty()
    }

    /// Every file it names, with the old name of a moved one.
    pub fn files(&self) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        let mut fields = self.0.split('\0');
        while let Some(field) = fields.next() {
            let (Some(kind), Some(path)) = (field.get(..2), field.get(3..)) else { continue };
            found.insert(path.to_string());
            if kind.contains(['R', 'C']) {
                found.extend(fields.next().map(str::to_string));
            }
        }
        found
    }
}

/// What Git said to a command, by the folder it ran in and its arguments.
type Given = HashMap<(PathBuf, Vec<String>), Heard>;

/// The questions one read-only check puts to Git, and what Git answered. A check of a run looks at the
/// same folder from several sides, and starting Git is nearly all of its time, so within one check the
/// same command in the same folder is started once; what is concluded from the answer is still checked
/// every time.
///
/// An answer is a fact only of that moment. `recovery::inspect` makes one of these and drops it before it
/// returns: it changes no repository meanwhile, and nothing that goes on from there (another run, another
/// request, `assert_ready` before a merge) sees it.
pub struct Answers {
    /// `None`: every question is asked each time.
    given: Option<Mutex<Given>>,
    limit: Duration,
    env: Env,
    /// `-c` settings in front of every command.
    settings: Vec<String>,
    /// The checks as they were before answers were reused, to compare with.
    #[cfg(test)]
    pub(crate) before: bool,
}

const STATUS: [&str; 8] = [
    "--no-optional-locks",
    "status",
    "--porcelain=v1",
    "-z",
    "--branch",
    "--no-ahead-behind",
    "--untracked-files=all",
    "--ignore-submodules=none",
];
const STANDING: [&str; 6] = ["rev-parse", "--path-format=absolute", "--git-common-dir", "HEAD", "--symbolic-full-name", "HEAD"];
const WORK_TREES: [&str; 4] = ["worktree", "list", "--porcelain", "-z"];
const NAMES: [&str; 7] = ["diff", "--no-ext-diff", "--no-textconv", "--name-only", "-z", "--no-renames", "--ignore-submodules=none"];
/// In front of every question. A tag that is called HEAD too would make Git leave the name out of [`STANDING`] and
/// exit with 0. Of that and of line ends it would change it also remarks elsewhere, which is no complaint.
pub(crate) const QUIET: [&str; 4] = ["-c", "core.warnAmbiguousRefs=false", "-c", "core.safecrlf=false"];

/// No `.git` and no bare repository in the folder nor in any above it. `false` also when the disk does not say.
fn outside_of_git(cwd: &Path) -> bool {
    let absent = |p: PathBuf| p.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    let Ok(real) = std::fs::canonicalize(cwd) else { return false };
    real.ancestors().all(|dir| absent(dir.join(".git")) && (absent(dir.join("HEAD")) || absent(dir.join("objects"))))
}

/// What is behind the line of the branch in a `git status --branch -z`. A Git that cannot read the branch prints
/// that line without a name and without an end.
fn behind_branch(printed: &str) -> Option<&str> {
    let (first, rest) = printed.split_once('\0')?;
    let on = first.strip_prefix("## ")?;
    let named = on.strip_prefix("No commits yet on ").unwrap_or(on).split("...").next()?;
    (on == "HEAD (no branch)" || !named.is_empty() && !named.contains(' ')).then_some(rest)
}

impl Answers {
    pub fn never_reused() -> Answers {
        Answers::within(GIT_TIME_LIMIT)
    }

    /// As [`Answers::never_reused`], with another time limit for each command.
    pub fn within(limit: Duration) -> Answers {
        Answers {
            given: None,
            limit,
            env: git_env(&[]),
            settings: Vec::new(),
            #[cfg(test)]
            before: false,
        }
    }

    pub fn of_one_check(limit: Duration) -> Answers {
        Answers { given: Some(Default::default()), ..Answers::within(limit) }
    }

    /// Git started with exactly this environment and these `-c` settings.
    pub fn with(env: Env, settings: Vec<String>, limit: Duration) -> Answers {
        Answers { env, settings, ..Answers::within(limit) }
    }

    /// Git reads this file as the user's settings, and no settings of the computer: what a test sees is then the
    /// same on every computer.
    #[cfg(test)]
    pub(crate) fn under(self, settings: &Path) -> Answers {
        let settings = settings.to_string_lossy();
        Answers { env: git_env(&[("GIT_CONFIG_NOSYSTEM", "1"), ("GIT_CONFIG_GLOBAL", &settings)]), ..self }
    }

    /// Whether an answer may be an earlier one.
    pub fn keeps(&self) -> bool {
        self.given.is_some()
    }

    fn earlier(&self, cwd: &Path, args: &[&str]) -> Option<Heard> {
        let given = self.given.as_ref()?.lock().unwrap_or_else(|p| p.into_inner());
        given.get(&(cwd.to_path_buf(), args.iter().map(|a| a.to_string()).collect())).cloned()
    }

    fn keep(&self, cwd: &Path, args: &[&str], heard: &Heard) {
        if let Some(given) = &self.given {
            let question = (cwd.to_path_buf(), args.iter().map(|a| a.to_string()).collect());
            given.lock().unwrap_or_else(|p| p.into_inner()).insert(question, heard.clone());
        }
    }

    async fn raw(&self, cwd: &Path, args: &[&str], input: Option<&[u8]>) -> Git {
        let args: Vec<&str> = QUIET.into_iter().chain(self.settings.iter().map(String::as_str)).chain(args.iter().copied()).collect();
        run_git(cwd, &args, self.limit, self.env.clone(), input).await
    }

    async fn anew(&self, cwd: &Path, args: &[&str]) -> Said<Heard> {
        self.raw(cwd, args, None).await.heard()
    }

    async fn ask(&self, cwd: &Path, args: &[&str]) -> Said<Heard> {
        if let Some(heard) = self.earlier(cwd, args) {
            return Ok(heard);
        }
        let heard = self.anew(cwd, args).await?;
        self.keep(cwd, args, &heard);
        Ok(heard)
    }

    /// `no`, if Git complained of nothing beside it. What it also says to a command that looks at nothing but the
    /// folder and the settings is not about the question.
    async fn no<T>(&self, cwd: &Path, heard: &Heard, no: T) -> Said<T> {
        if heard.complaint.is_empty() {
            return Ok(no);
        }
        let always = self.anew(cwd, &["rev-parse", "--git-dir"]).await.map(|h| h.complaint).unwrap_or_default();
        let own: Vec<&str> = heard.complaint.lines().filter(|l| !always.lines().any(|a| a == *l)).collect();
        if own.is_empty() { Ok(no) } else { Err(NoAnswer { ended: Ended::Exited, words: own.join("\n") }) }
    }

    /// What a command prints that has nothing to say when there is nothing.
    async fn text(&self, cwd: &Path, args: &[&str]) -> Said<String> {
        let heard = self.anew(cwd, args).await?;
        if heard.text.is_empty() { self.no(cwd, &heard, String::new()).await } else { Ok(heard.text) }
    }

    async fn list(&self, cwd: &Path, args: &[&str]) -> Said<Vec<String>> {
        Ok(names(&self.text(cwd, args).await?))
    }
}

/// The questions.
impl Answers {
    /// Where the folder is in Git, with one command as long as it is on a commit.
    pub async fn place(&self, cwd: &Path) -> Said<Place> {
        let silent = match self.ask(cwd, &STANDING).await {
            Ok(Heard { text: out, .. }) => {
                // From the end: only the folder can hold a line break of its own.
                let mut from_end = line(&out).rsplitn(3, '\n').map(|l| l.strip_suffix('\r').unwrap_or(l));
                return match (from_end.next(), from_end.next(), from_end.next()) {
                    (Some("HEAD"), Some(sha), Some(_)) if is_id(sha) => Ok(Place::Detached { sha: sha.into() }),
                    (Some(branch), Some(sha), Some(common))
                        if is_id(sha) && branch.starts_with("refs/heads/") && Path::new(common).is_absolute() =>
                    {
                        Ok(Place::Branch { common: common.into(), branch: branch.into(), sha: sha.into() })
                    }
                    _ => Err(garbled(&out)),
                };
            }
            Err(silent) => silent,
        };
        // Asked again it would only be waited for again.
        if silent.ended != Ended::Exited {
            return Err(silent);
        }
        if outside_of_git(cwd) {
            return Ok(Place::Nowhere);
        }
        let told = self.anew(cwd, &["--no-optional-locks", "status", "--porcelain=v2", "--branch", "--untracked-files=no"]).await?;
        let branch = told.text.lines().find_map(|l| l.strip_prefix("# branch.head "));
        // "(initial)" is also what it prints of a branch whose file is damaged: "(unknown)" is that one's name.
        let named = branch.filter(|b| !["(unknown)", "(detached)"].contains(b));
        match named.filter(|_| told.text.lines().any(|l| l == "# branch.oid (initial)")) {
            Some(branch) if self.tip(cwd, &format!("refs/heads/{branch}")).await?.is_none() => self.no(cwd, &told, Place::Unborn).await,
            _ => Err(silent),
        }
    }

    /// The common Git folder, `None` in no repository.
    pub async fn common_dir(&self, cwd: &Path) -> Said<Option<String>> {
        match self.ask(cwd, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).await {
            Ok(out) if Path::new(line(&out.text)).is_absolute() => Ok(Some(line(&out.text).into())),
            Ok(out) => Err(garbled(&out.text)),
            Err(silent) if silent.ended == Ended::Exited && outside_of_git(cwd) => Ok(None),
            Err(silent) => Err(silent),
        }
    }

    /// The root of the work tree the folder is in.
    pub async fn top(&self, cwd: &Path) -> Said<PathBuf> {
        let out = self.ask(cwd, &["rev-parse", "--show-toplevel"]).await?.text;
        if Path::new(line(&out)).is_absolute() { Ok(line(&out).into()) } else { Err(garbled(&out)) }
    }

    /// Whether the folder is in a work tree, and not in a `.git` folder or a bare repository.
    pub async fn in_work_tree(&self, cwd: &Path) -> Said<bool> {
        let out = self.ask(cwd, &["rev-parse", "--is-inside-work-tree"]).await?;
        match line(&out.text) {
            "true" => Ok(true),
            "false" => self.no(cwd, &out, false).await,
            _ => Err(garbled(&out.text)),
        }
    }

    /// The commit the folder is at.
    pub async fn head(&self, cwd: &Path) -> Said<String> {
        let out = self.ask(cwd, &["rev-parse", "--verify", "HEAD^{commit}"]).await?.text;
        if is_id(line(&out)) { Ok(line(&out).into()) } else { Err(garbled(&out)) }
    }

    /// The commit a full ref (`refs/heads/…`) is at; `None` when there is no such ref.
    pub async fn tip(&self, cwd: &Path, reference: &str) -> Said<Option<String>> {
        // A ref Git cannot read is left out with a warning, and the exit code is 0.
        let out = self.anew(cwd, &["for-each-ref", "--format=%(objectname) %(refname)", reference]).await?;
        // The pattern also names what is below it.
        let mut found = None;
        for row in out.text.lines() {
            match row.split_once(' ') {
                Some((sha, name)) if is_id(sha) && name.starts_with("refs/") => found = found.or((name == reference).then_some(sha)),
                _ => return Err(garbled(&out.text)),
            }
        }
        match found {
            Some(sha) => Ok(Some(sha.into())),
            None if self.object_types(cwd, &[reference]).await? == [None] => self.no(cwd, &out, None).await,
            None => Err(garbled(&out.text)),
        }
    }

    /// Whether `tip` is `commit` or has it below.
    pub async fn contains(&self, cwd: &Path, tip: &str, commit: &str) -> Said<bool> {
        let without = format!("^{tip}");
        let args = ["rev-list", "--count", "--max-count=1", commit, &without, "--"];
        if self.earlier(cwd, &args).is_some() {
            return Ok(true);
        }
        // How many commits it has that are not below `tip`.
        let out = self.anew(cwd, &args).await?;
        match line(&out.text) {
            "0" => {
                self.keep(cwd, &args, &out);
                Ok(true)
            }
            "1" => self.no(cwd, &out, false).await,
            _ => Err(garbled(&out.text)),
        }
    }

    /// Whether every one names a commit object by its full id. One command for all that were not confirmed yet.
    pub async fn are_commits(&self, cwd: &Path, shas: &[&str]) -> Said<bool> {
        let unique: BTreeSet<&str> = shas.iter().copied().collect();
        // Also keeps anything `rev-parse` could take for an option away from it.
        if !unique.iter().all(|sha| is_id(sha)) {
            return Ok(false);
        }
        let mut open: Vec<(&str, String)> = unique.into_iter().map(|sha| (sha, format!("{sha}^{{commit}}"))).collect();
        open.retain(|(sha, spec)| self.earlier(cwd, &["rev-parse", spec]).is_none_or(|h| h.text != *sha));
        if open.is_empty() {
            return Ok(true);
        }
        let args: Vec<&str> = std::iter::once("rev-parse").chain(open.iter().map(|(_, spec)| spec.as_str())).collect();
        // One line each, in order: a tag of that name answers with something else.
        let silent = match self.anew(cwd, &args).await {
            Ok(out) if out.text.lines().eq(open.iter().map(|(sha, _)| *sha)) => {
                for (sha, spec) in &open {
                    self.keep(cwd, &["rev-parse", spec], &Heard { text: sha.to_string(), ..out.clone() });
                }
                return Ok(true);
            }
            Ok(out) if out.text.lines().count() == open.len() && out.text.lines().all(is_id) => return self.no(cwd, &out, false).await,
            Ok(out) => return Err(garbled(&out.text)),
            Err(silent) => silent,
        };
        if silent.ended != Ended::Exited {
            return Err(silent);
        }
        // This one prints what is wrong: another type, or "missing"; of a damaged one it complains.
        let kinds = self.object_types(cwd, &open.iter().map(|(sha, _)| *sha).collect::<Vec<_>>()).await?;
        if kinds.iter().any(|kind| kind.as_deref() != Some("commit")) { Ok(false) } else { Err(silent) }
    }

    /// The type of each object, `None` where there is none.
    pub async fn object_types(&self, cwd: &Path, ids: &[&str]) -> Said<Vec<Option<String>>> {
        let input = ids.iter().fold(String::new(), |all, id| all + id + "\n");
        let out = self.raw(cwd, &["cat-file", "--batch-check=%(objecttype)"], Some(input.as_bytes())).await.heard()?;
        let kind = |(printed, id): (&str, &&str)| match printed {
            "commit" | "tree" | "blob" | "tag" => Ok(Some(printed.to_string())),
            _ if printed.strip_prefix(*id) == Some(" missing") => Ok(None),
            _ => Err(garbled(&out.text)),
        };
        if out.text.lines().count() != ids.len() {
            return Err(garbled(&out.text));
        }
        let kinds = out.text.lines().zip(ids).map(kind).collect::<Said<Vec<_>>>()?;
        if kinds.contains(&None) { self.no(cwd, &out, kinds).await } else { Ok(kinds) }
    }

    /// The commit a name stands for, `None` when there is none.
    pub async fn commit_of(&self, cwd: &Path, name: &str) -> Said<Option<String>> {
        let spec = format!("{name}^{{commit}}");
        let silent = match self.anew(cwd, &["rev-parse", "--verify", "--end-of-options", &spec]).await {
            Ok(out) if is_id(line(&out.text)) => return Ok(Some(line(&out.text).into())),
            Ok(out) => return Err(garbled(&out.text)),
            Err(silent) => silent,
        };
        if silent.ended != Ended::Exited || name.contains(['\n', '\r']) {
            return Err(silent);
        }
        if self.object_types(cwd, &[&spec]).await? != [None] {
            return Err(silent);
        }
        if is_id(name) {
            return Ok(None);
        }
        // Of a branch whose file is all zeros it also says "missing", and complains only here.
        let whole = |kind: &str| if name.starts_with("refs/") { name.to_string() } else { format!("refs/{kind}/{name}") };
        for kind in ["heads", "tags", "remotes"] {
            if self.tip(cwd, &whole(kind)).await?.is_some() {
                return Err(silent);
            }
        }
        Ok(None)
    }

    /// The first common ancestor of two commits.
    pub async fn common_ancestor(&self, cwd: &Path, one: &str, other: &str) -> Said<String> {
        let out = self.ask(cwd, &["merge-base", one, other]).await?.text;
        if is_id(line(&out)) { Ok(line(&out).into()) } else { Err(garbled(&out)) }
    }

    /// Every commit `to` has and `from` has not, at most `most`.
    pub async fn between(&self, cwd: &Path, from: &str, to: &str, most: usize) -> Said<Vec<String>> {
        let out = self.text(cwd, &["rev-list", &format!("--max-count={most}"), &format!("{from}..{to}"), "--"]).await?;
        if out.lines().all(is_id) { Ok(out.lines().map(str::to_string).collect()) } else { Err(garbled(&out)) }
    }

    /// The registered work trees; of an earlier answer when `again` is not set and there is one.
    pub async fn work_trees(&self, cwd: &Path, again: bool) -> Said<Vec<WorkTree>> {
        let list = match self.earlier(cwd, &WORK_TREES).filter(|_| !again) {
            Some(list) => list.text,
            None => {
                // While one is being made it would name half of it.
                let list = in_turn(cwd, &WORK_TREES, self.limit, self.env.clone()).await.heard()?;
                // What it leaves out counts too.
                self.no(cwd, &list, ()).await?;
                self.keep(cwd, &WORK_TREES, &list);
                list.text
            }
        };
        let mut found = Vec::new();
        for block in list.split("\0\0").filter(|b| !b.trim_matches('\0').is_empty()) {
            let fields = names(block);
            let after = |key: &str| fields.iter().find_map(|f| f.strip_prefix(key)).map(str::to_string);
            // One of a bare repository has no HEAD.
            let path = after("worktree ").ok_or_else(|| garbled(&list))?;
            found.push(WorkTree { path, head: after("HEAD ").unwrap_or_default(), branch: after("branch ") });
        }
        // The one that was asked in is always in it.
        if found.is_empty() { Err(garbled(&list)) } else { Ok(found) }
    }

    /// What is not committed in the work tree, new files too.
    pub async fn status(&self, cwd: &Path) -> Said<Status> {
        let out = self.ask(cwd, &STATUS).await?;
        match behind_branch(&out.text) {
            Some("") => self.no(cwd, &out, Status(String::new())).await,
            Some(rest) => Ok(Status(rest.into())),
            None => Err(garbled(&out.text)),
        }
    }

    /// The files that differ between two commits, in content or mode.
    pub async fn changed(&self, cwd: &Path, from: &str, to: &str) -> Said<Vec<String>> {
        if from == to {
            return Ok(vec![]);
        }
        self.list(cwd, &[&NAMES[..], &[from, to, "--"]].concat()).await
    }

    /// The files one commit has and another has not, whatever became of them.
    pub async fn gone(&self, cwd: &Path, from: &str, to: &str) -> Said<Vec<String>> {
        if from == to {
            return Ok(vec![]);
        }
        self.list(cwd, &[&NAMES[..], &["--diff-filter=D", from, to, "--"]].concat()).await
    }

    /// The files any commit on the way from one commit to another changed, along the first parents of merges.
    pub async fn changed_on_the_way(&self, cwd: &Path, from: &str, to: &str) -> Said<Vec<String>> {
        if from == to {
            return Ok(vec![]);
        }
        let range = format!("{from}..{to}");
        let args = ["log", "--format=", "--name-only", "-z", "--no-renames", "--diff-merges=first-parent", &range, "--"];
        self.list(cwd, &args).await
    }

    /// As [`Answers::changed_on_the_way`], merges compared with every parent.
    pub async fn touched(&self, cwd: &Path, from: &str, to: &str) -> Said<Vec<String>> {
        if from == to {
            return Ok(vec![]);
        }
        let range = format!("{from}..{to}");
        self.list(cwd, &["log", "--format=", "--name-only", "-z", "--no-renames", "-m", &range, "--"]).await
    }

    /// The files of the index that are not as in `commit`.
    pub async fn indexed(&self, cwd: &Path, commit: &str) -> Said<Vec<String>> {
        self.list(cwd, &[&["--no-optional-locks"], &NAMES[..], &["--cached", commit, "--"]].concat()).await
    }

    /// The files of the work tree that are not as in the index.
    pub async fn unstaged(&self, cwd: &Path) -> Said<Vec<String>> {
        self.list(cwd, &[&["--no-optional-locks"][..], &NAMES[..], &["--"]].concat()).await
    }

    /// The recorded files of the work tree that are not as in the commit it is at.
    pub async fn edited(&self, cwd: &Path) -> Said<Vec<String>> {
        self.list(cwd, &["diff", "--name-only", "-z", "--no-renames", "HEAD", "--"]).await
    }

    /// The files Git does not know and does not ignore.
    pub async fn untracked(&self, cwd: &Path) -> Said<Vec<String>> {
        self.list(cwd, &["ls-files", "--others", "--exclude-standard", "-z", "--"]).await
    }

    /// Whether the index has this file.
    pub async fn is_tracked(&self, cwd: &Path, file: &str) -> Said<bool> {
        let out = self.text(cwd, &["--literal-pathspecs", "ls-files", "-z", "--", file]).await?;
        match names(&out).as_slice() {
            [] if self.object_types(cwd, &[&format!(":0:{file}")]).await? == [None] => Ok(false),
            [one] if one == file => Ok(true),
            _ => Err(garbled(&out)),
        }
    }

    /// The differences of the recorded files from `commit` as a patch; `None` when it is longer than `most`.
    pub async fn patch(&self, cwd: &Path, commit: &str, most: usize) -> Said<Option<String>> {
        let args = ["--no-optional-locks", "diff", "--no-ext-diff", "--no-textconv", "--no-color", commit, "--"];
        let out = self.raw(cwd, &args, None).await;
        // Too long to be read to its end, and it did come to its end.
        if out.code == Some(0) && out.stdout.len() > most {
            return Ok(None);
        }
        let heard = out.heard()?;
        if heard.text.is_empty() { self.no(cwd, &heard, Some(String::new())).await } else { Ok(Some(heard.text)) }
    }

    /// The same for one file, with its first `most` bytes at least.
    pub async fn patch_of(&self, cwd: &Path, file: &str) -> Said<String> {
        let args = ["--literal-pathspecs", "diff", "--unified=3", "HEAD", "--", file];
        let out = self.raw(cwd, &args, None).await;
        // Cut off, it still came to its end.
        if out.code == Some(0) && !out.stdout.is_empty() {
            return Ok(out.stdout);
        }
        let heard = out.heard()?;
        self.no(cwd, &heard, heard.text.clone()).await
    }

    /// `git diff --numstat -z HEAD`: lines added, lines deleted (`None` for a binary file) and the file.
    pub async fn line_counts(&self, cwd: &Path) -> Said<Vec<(Option<i64>, Option<i64>, String)>> {
        let out = self.text(cwd, &["diff", "--no-renames", "--numstat", "-z", "HEAD"]).await?;
        let row = |row: String| {
            let mut parts = row.splitn(3, '\t');
            let (Some(more), Some(less), Some(file)) = (parts.next(), parts.next(), parts.next()) else { return Err(garbled(&out)) };
            Ok((more.parse().ok(), less.parse().ok(), file.to_string()))
        };
        names(&out).into_iter().map(row).collect()
    }

    /// `git diff --name-status -z HEAD`: the letter and the file.
    pub async fn kinds(&self, cwd: &Path) -> Said<HashMap<String, String>> {
        let out = self.text(cwd, &["diff", "--no-renames", "--name-status", "-z", "HEAD"]).await?;
        let fields = names(&out);
        if fields.len() % 2 == 1 {
            return Err(garbled(&out));
        }
        Ok(fields.chunks(2).map(|pair| (pair[1].clone(), pair[0].clone())).collect())
    }

    /// `git diff --raw -z` between two commits.
    pub async fn raw_changes(&self, cwd: &Path, from: &str, to: &str) -> Said<String> {
        let args = ["diff", "--raw", "-z", "--no-abbrev", "--no-renames", "--no-ext-diff", "--no-textconv", from, to, "--"];
        self.text(cwd, &args).await
    }

    /// What is at `file` in a commit, `None` when nothing is.
    pub async fn entry(&self, cwd: &Path, commit: &str, file: &str) -> Said<Option<Entry>> {
        let out = self.text(cwd, &["--literal-pathspecs", "ls-tree", "-z", "--full-tree", commit, "--", file]).await?;
        let Some(row) = names(&out).into_iter().next() else {
            let there = self.object_types(cwd, &[&format!("{commit}:{file}")]).await?;
            return if there == [None] { Ok(None) } else { Err(garbled(&out)) };
        };
        let (facts, name) = row.split_once('\t').ok_or_else(|| garbled(&out))?;
        match facts.split(' ').collect::<Vec<_>>()[..] {
            [mode, kind, id] if name == file && is_id(id) => Ok(Some(Entry { mode: mode.into(), kind: kind.into(), id: id.into() })),
            _ => Err(garbled(&out)),
        }
    }

    /// The names at the root of a commit.
    pub async fn root(&self, cwd: &Path, commit: &str) -> Said<Vec<String>> {
        self.list(cwd, &["ls-tree", "-z", "--name-only", "--full-tree", commit]).await
    }

    /// `git ls-tree -rlz`: every entry of a commit with its size.
    pub async fn sizes(&self, cwd: &Path, commit: &str) -> Said<String> {
        self.text(cwd, &["ls-tree", "-rlz", commit]).await
    }

    /// The text of a file in a commit, `None` when there is no such file.
    pub async fn content(&self, cwd: &Path, commit: &str, file: &str) -> Said<Option<String>> {
        match self.entry(cwd, commit, file).await? {
            Some(entry) if entry.kind == "blob" => Ok(Some(self.anew(cwd, &["cat-file", "blob", &entry.id]).await?.text)),
            _ => Ok(None),
        }
    }

    /// A setting, `None` when it is not set.
    pub async fn setting(&self, cwd: &Path, key: &str) -> Said<Option<String>> {
        let out = self.anew(cwd, &["config", "--default", "", "--get", key]).await?;
        match line(&out.text) {
            // Settings it could not read, it says of every command: here that is about the question.
            "" if !out.complaint.is_empty() => Err(NoAnswer { ended: Ended::Exited, words: out.complaint }),
            "" if out.text.is_empty() => Err(garbled("")),
            "" => Ok(None),
            value => Ok(Some(value.into())),
        }
    }

    /// The file with the ignore rules of this repository only.
    pub async fn exclude_file(&self, cwd: &Path) -> Said<PathBuf> {
        let out = self.anew(cwd, &["rev-parse", "--git-path", "info/exclude"]).await?.text;
        if line(&out).is_empty() { Err(garbled(&out)) } else { Ok(cwd.join(line(&out))) }
    }

    /// `git --version`.
    pub async fn version(&self, cwd: &Path) -> Said<String> {
        let out = self.anew(cwd, &["--version"]).await?.text;
        out.trim().strip_prefix("git version ").map(str::to_string).ok_or_else(|| garbled(&out))
    }
}

/// Tests only: a Git that ends in a way of the test's choosing instead of being started.
#[cfg(test)]
pub(crate) mod staged {
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::super::{Ended, Git};

    type When = Box<dyn Fn(&Path, &[&str]) -> bool + Send + Sync>;

    /// The end, or with `Err` what a real Git complains of beside its answer.
    type Rule = (u64, When, Result<Git, String>);

    static RULES: Mutex<Vec<Rule>> = Mutex::new(Vec::new());

    /// Every way there is for a Git not to answer, by name: its own exit code and words, or none.
    pub(crate) const ENDS: [(&str, Ended, Option<i32>, &str); 9] = [
        ("exit 1, silent", Ended::Exited, Some(1), ""),
        ("exit 1, with words", Ended::Exited, Some(1), "warning: unable to access a file"),
        ("exit 128, silent", Ended::Exited, Some(128), ""),
        ("exit 137", Ended::Exited, Some(137), ""),
        ("crash 0xC0000142", Ended::Exited, Some(0xC000_0142_u32 as i32), ""),
        ("crash 0xC0000005", Ended::Exited, Some(0xC000_0005_u32 as i32), ""),
        ("killed", Ended::Broken, None, ""),
        ("stopped", Ended::Stopped, None, ""),
        ("out of time", Ended::TimedOut, None, ""),
    ];

    pub(crate) fn end(name: &str) -> Git {
        let (_, ended, code, words) = ENDS.into_iter().find(|e| e.0 == name).expect("no such end");
        Git { ok: false, ended, code, stdout: String::new(), stderr: words.into() }
    }

    /// In force until it is dropped.
    pub(crate) struct Staged(u64);

    impl Drop for Staged {
        fn drop(&mut self) {
            RULES.lock().unwrap_or_else(|p| p.into_inner()).retain(|r| r.0 != self.0);
        }
    }

    pub(crate) fn stage(git: Git, when: impl Fn(&Path, &[&str]) -> bool + Send + Sync + 'static) -> Staged {
        rule(Ok(git), when)
    }

    /// Git runs, and `words` is on its error output too.
    pub(crate) fn complain(words: &str, when: impl Fn(&Path, &[&str]) -> bool + Send + Sync + 'static) -> Staged {
        rule(Err(words.into()), when)
    }

    fn rule(what: Result<Git, String>, when: impl Fn(&Path, &[&str]) -> bool + Send + Sync + 'static) -> Staged {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        RULES.lock().unwrap_or_else(|p| p.into_inner()).push((id, Box::new(when), what));
        Staged(id)
    }

    /// Commands in `dir` or below it that have all of `words` among their arguments.
    pub(crate) fn asked_in(dir: &Path, words: &[&str]) -> impl Fn(&Path, &[&str]) -> bool + Send + Sync + use<> {
        let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let (dir, words) = (real(dir), words.iter().map(|w| w.to_string()).collect::<Vec<_>>());
        move |cwd, args| words.iter().all(|w| args.contains(&w.as_str())) && real(cwd).starts_with(&dir)
    }

    pub(in super::super) fn ending(cwd: &Path, args: &[&str]) -> Option<Git> {
        let rules = RULES.lock().unwrap_or_else(|p| p.into_inner());
        rules.iter().find_map(|(_, when, what)| what.as_ref().ok().filter(|_| when(cwd, args)).cloned())
    }

    pub(in super::super) fn complaining(cwd: &Path, args: &[&str], mut git: Git) -> Git {
        let rules = RULES.lock().unwrap_or_else(|p| p.into_inner());
        for words in rules.iter().filter_map(|(_, when, what)| what.as_ref().err().filter(|_| when(cwd, args))) {
            git.stderr.push_str(words);
        }
        git
    }
}

#[cfg(test)]
#[path = "worktree_answers_tests.rs"]
mod tests;
