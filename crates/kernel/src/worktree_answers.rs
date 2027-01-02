//! The questions the kernel puts to Git, all of them. One rule: an answer is what a Git that exited with 0
//! printed. Any other end is [`NoAnswer`], whatever it printed and whatever the exit code usually means: a Git
//! that was killed or crashed exits with 1 or 128 too, and says nothing.
//!
//! A "no" (there is none, it is not one) needs more, for Git also exits with 0 when it could not read what it was
//! asked about, and then the "no" is only what is left over. It does not always complain of that. A "no" is an
//! answer when all five are there:
//! 0. the gate is passed (`worktree_gate.rs`): the disk says that every part Git answers from is there and can be read;
//! 1. the exit code is 0;
//! 2. the output has the sign of the "no" that is in the table;
//! 3. the witness of the table: something the same question had to read, and that Git printed or could not have
//!    done without;
//! 4. Git complained of nothing. A line it says of every command in that folder is about the user's settings and
//!    does not count, unless the repository borrows its objects from another one ([`Answers::no`] asks).
//!
//! One of them missing is [`NoAnswer`]. A "yes" that is printed stands beside any complaint.
//!
//! What the witness has to be depends on the kind of the "no":
//! - a: how things stand to each other. Both were read.
//! - b: whether there is an object the kernel knows from before. No witness is enough: `missing` is never a "no", it
//!   is told as "was here, and Git does not find it now" ([`Ended::Lost`]).
//! - c: whether there is something the kernel does not know. The commit `HEAD` is at could be read in the same
//!   command (`HEAD` in the table); in a project without one it is proved first that there is none.
//!
//! | question | the "no" it can give | kind | its sign | its witness |
//! |---|---|---|---|---|
//! | `place` | in no repository | c | the disk: no `.git` and no bare repository in the folder nor in any above it | each of these folders could be looked at |
//! | `place` | no commit yet | c | `# branch.oid (initial)`, no line for the ref of the branch, `<ref> missing`, and no commit in all refs and logs | the name of the branch could be read from `HEAD`, and every ref and log, or it fails |
//! | `common_dir` | in no repository | c | the disk, as for `place` | as for `place` |
//! | `in_work_tree` | not in a work tree | c | `false` | Git found the repository, or it fails |
//! | `tip` | no such branch | c | no line for the name, and `<name> missing` | `HEAD` |
//! | `contains` | not below | a | `1`, and the first common commit is another one or there is none | both commits: the common one was found from both, or all below both was counted |
//! | `can_say_no` | no such object | c | `<id> missing`, of an id no object has | `HEAD` |
//! | `are_commits` | not all are commits | b | another id or another type; never `missing` | the object itself, of which Git printed the type |
//! | `commit_of` | no such commit | c | `<name>^{commit} missing`, and no ref of that name; of an id another type, never `missing` | `HEAD`; of an id the object itself |
//! | `between` | no commit between | a | nothing at all | both commits are walked from, or it fails |
//! | `work_tree` | not registered | a | a list that begins with the main work tree, without it | the main work tree |
//! | `status` | nothing to commit | a | the line of the branch, and nothing after it | the commit is compared with, or it fails |
//! | `changed` | no such file | a | nothing at all | both commits are compared, or it fails |
//! | `gone` | no such file | a | nothing at all | both commits are compared, or it fails |
//! | `changed_on_the_way` | no such file | a | nothing at all | both commits are walked from, or it fails |
//! | `touched` | no such file | a | nothing at all | both commits are walked from, or it fails |
//! | `indexed` | no such file | a | nothing at all | the commit is compared with, or it fails |
//! | `unstaged` | no such file | a | nothing at all | the index is read, or it fails |
//! | `edited` | no such file | a | nothing at all | the commit is compared with, or it fails |
//! | `untracked` | no such file | a | nothing at all | the index is read, or it fails |
//! | `is_tracked` | not in the index | c | nothing at all, and `:0:<file> missing` | `HEAD` |
//! | `patch` | no difference | a | nothing at all | the commit is compared with, or it fails |
//! | `patch_of` | no difference | a | nothing at all | the commit is compared with, or it fails |
//! | `patch_of_from` | no difference | a | nothing at all | the commit is compared with, or it fails |
//! | `line_counts` | no such file | a | nothing at all | the commit is compared with, or it fails |
//! | `line_counts_from` | no such file | a | nothing at all | the commit is compared with, or it fails |
//! | `kinds` | no such file | a | nothing at all | the commit is compared with, or it fails |
//! | `kinds_from` | no such file | a | nothing at all | the commit is compared with, or it fails |
//! | `refs_under` | no such ref | c | nothing at all, and `<prefix> missing` | `HEAD` |
//! | `raw_changes` | no difference | a | nothing at all | both commits are compared, or it fails |
//! | `entry` | nothing at that path | c | nothing at all, and `<commit>:<file> missing` | the commit that was asked about |
//! | `root` | an empty commit | a | nothing at all | the commit is listed, or it fails |
//! | `sizes` | an empty commit | a | nothing at all | the commit is listed, or it fails |
//! | `content` | no such file | c | as for `entry` | as for `entry` |
//! | `setting` | not set | c | the empty line of `--default` | the settings are read, or it fails |
//!
//! "Nothing at all" is the only sign Git has for an empty list; "or it fails" are commands that exit with another code
//! when they cannot read that, which the tests prove with damaged repositories. The others (`top`, `head`,
//! `common_ancestor`, `stashes`, `exclude_file`, `hash_object`, `version`) can only say what is there.
//!
//! The fields of a raw result ([`Git`]) are private to `worktree.rs` and this file, so nobody else can read an
//! exit code; `scripts/git-answers.test.mjs` guards what the compiler does not see. `worktree_answers_tests.rs`
//! has every question and every "no" of the table, ends Git in every way there is and has it complain.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use super::gate::{self, About};
use super::{Ended, GIT_TIME_LIMIT, Git, git_env, run_git};
use crate::process::Env;

/// Git did not say. `words` is what it printed when it ended with an error of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoAnswer {
    pub ended: Ended,
    pub words: String,
}

impl NoAnswer {
    /// An object the kernel has seen in this project is not found: that says something is wrong, not that it never was.
    /// `beside` is what Git complained of when it said "missing", `words` what it said when it was first asked.
    fn lost(id: &str, beside: &str, words: &str) -> NoAnswer {
        let git = NoAnswer { ended: Ended::Exited, words: format!("{beside}\n{words}").trim().into() }.words_told();
        let said = if git.is_empty() { git } else { format!("（git 的原话：{git}）") };
        let id = id.get(..12).unwrap_or(id);
        NoAnswer { ended: Ended::Lost, words: format!("提交 {id} 以前在这个项目里，现在 git 找不到了{said}") }
    }

    /// The line that says what went wrong; Git may put its remarks about the settings in front of it.
    fn words_told(&self) -> String {
        let line = self.words.lines().find(|l| is_error(l)).or(self.words.lines().next());
        line.unwrap_or_default().trim().chars().take(200).collect()
    }

    /// Git's own words in full, or what ended it.
    pub fn in_full(self) -> String {
        match self.ended {
            Ended::Exited if !self.words.is_empty() => self.words,
            _ => self.told(),
        }
    }

    /// For the user, as part of a sentence.
    pub fn told(&self) -> String {
        let words = self.words_told();
        if [Ended::Lost, Ended::Unsound].contains(&self.ended) && !words.is_empty() {
            words
        } else if self.ended == Ended::Exited && !words.is_empty() {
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

    /// [`Git::printed`] for who must not miss anything: Git leaves out what it complains about and still ends well,
    /// so with a complaint beside it this is no answer.
    pub fn printed_in_peace(self) -> Said<String> {
        match self.heard()? {
            Heard { text, complaint } if complaint.is_empty() => Ok(text),
            Heard { complaint, .. } => Err(NoAnswer { ended: Ended::Exited, words: complaint }),
        }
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

/// Whether Git calls this line an error.
pub(super) fn is_error(line: &str) -> bool {
    line.starts_with("fatal:") || line.starts_with("error:")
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
    /// In a repository that has no commit yet.
    Unborn,
    /// On a branch that is at no commit, in a repository that has some: the file of the branch is gone, `HEAD` names
    /// another one, or a history of its own was to begin.
    Adrift,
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

    /// Splits status entries into `(tracked, untracked)` paths (including old paths of renames/copies).
    pub fn partitioned(&self) -> (Vec<String>, Vec<String>) {
        let mut tracked = BTreeSet::new();
        let mut untracked = BTreeSet::new();
        let mut fields = self.0.split('\0');
        while let Some(field) = fields.next() {
            let (Some(kind), Some(path)) = (field.get(..2), field.get(3..)) else { continue };
            if kind == "??" {
                untracked.insert(path.to_string());
            } else {
                tracked.insert(path.to_string());
                if kind.contains(['R', 'C']) {
                    tracked.extend(fields.next().map(str::to_string));
                }
            }
        }
        (tracked.into_iter().collect(), untracked.into_iter().collect())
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

/// The witness for what the kernel does not know: the commit the folder is at.
const HEAD: &str = "HEAD^{commit}";

/// The disk says that there is nothing; not that it could not be looked at.
pub(super) fn absent(path: &Path) -> bool {
    path.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

/// No `.git` and no bare repository in the folder nor in any above it. `false` also when the disk does not say.
fn outside_of_git(cwd: &Path) -> bool {
    let Ok(real) = std::fs::canonicalize(cwd) else { return false };
    real.ancestors().all(|dir| absent(&dir.join(".git")) && (absent(&dir.join("HEAD")) || absent(&dir.join("objects"))))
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

    /// As [`Answers::with`], remembering read-only answers until [`Answers::clear`].
    pub(crate) fn with_cache(env: Env, settings: Vec<String>, limit: Duration) -> Answers {
        Answers { given: Some(Default::default()), ..Answers::with(env, settings, limit) }
    }

    /// Drops every remembered answer, so what follows is asked anew.
    pub fn clear(&self) {
        if let Some(given) = &self.given {
            given.lock().unwrap_or_else(|p| p.into_inner()).clear();
        }
    }

    /// Git reads this file as the user's settings, and no settings of the computer: what a test sees is then the
    /// same on every computer.
    #[cfg(test)]
    pub(crate) fn under(self, settings: &Path) -> Answers {
        let settings = settings.to_string_lossy();
        Answers { env: git_env(&[("GIT_CONFIG_NOSYSTEM", "1"), ("GIT_CONFIG_GLOBAL", &settings)]), ..self }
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
    /// folder and the settings is not about the question. With objects borrowed from another repository it is: Git
    /// then says at every command that it cannot find them.
    async fn no<T>(&self, cwd: &Path, heard: &Heard, no: T) -> Said<T> {
        self.no_about(cwd, heard, About::Anything, no).await
    }

    async fn no_about<T>(&self, cwd: &Path, heard: &Heard, about: About<'_>, no: T) -> Said<T> {
        self.gate(cwd, about)?;
        if heard.complaint.is_empty() {
            return Ok(no);
        }
        let always = match self.anew(cwd, &["rev-parse", "--git-dir", "--git-path", "objects/info/alternates"]).await {
            Ok(always) if always.text.lines().last().is_some_and(|file| absent(&cwd.join(file))) => always.complaint,
            Ok(_) | Err(_) => String::new(),
        };
        let own: Vec<&str> = heard.complaint.lines().filter(|l| !always.lines().any(|a| a == *l)).collect();
        if own.is_empty() { Ok(no) } else { Err(NoAnswer { ended: Ended::Exited, words: own.join("\n") }) }
    }

    /// The one gate in front of every "no": whether all that Git answers from is there and can be read.
    fn gate(&self, cwd: &Path, about: About<'_>) -> Said<()> {
        let looked = format!("{about:?}");
        if self.earlier(cwd, &[&looked]).is_none() {
            gate::askable(cwd, about).map_err(|words| NoAnswer { ended: Ended::Unsound, words })?;
            self.keep(cwd, &[&looked], &Heard { text: String::new(), complaint: String::new() });
        }
        Ok(())
    }

    /// Disk-only gate check without spawning git.
    pub(crate) fn check_gate(&self, cwd: &Path) -> Said<()> {
        self.gate(cwd, About::Anything)
    }

    /// The type of each object, `None` where Git says "missing", which is no "no" yet.
    async fn batch(&self, cwd: &Path, ids: &[&str]) -> Said<(Vec<Option<String>>, Heard)> {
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
        Ok((kinds, out))
    }

    /// As [`Answers::batch`]: `None` is a "no", because `witness` was read by the same command.
    async fn beside(&self, cwd: &Path, ids: &[&str], witness: &str) -> Said<Vec<Option<String>>> {
        let (mut kinds, out) = self.batch(cwd, &[ids, &[witness]].concat()).await?;
        let seen = kinds.pop().flatten();
        if !kinds.contains(&None) {
            return Ok(kinds);
        }
        self.no(cwd, &out, ()).await?;
        if seen.as_deref() == Some("commit") || seen.is_none() && witness == HEAD && self.without_commit(cwd).await? == Some(Place::Unborn)
        {
            Ok(kinds)
        } else {
            Err(NoAnswer { ended: Ended::Exited, words: format!("{witness} missing") })
        }
    }

    /// The commit a full ref is at by the list of refs. That it is not in it is no "no" yet.
    async fn listed(&self, cwd: &Path, reference: &str) -> Said<(Option<String>, Heard)> {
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
        Ok((found.map(str::to_string), out))
    }

    /// [`Place::Unborn`] or [`Place::Adrift`] of a folder on a branch that is at no commit; `None` when it is not known
    /// to be on one.
    async fn without_commit(&self, cwd: &Path) -> Said<Option<Place>> {
        let told = self.anew(cwd, &["--no-optional-locks", "status", "--porcelain=v2", "--branch", "--untracked-files=no"]).await?;
        let branch = told.text.lines().find_map(|l| l.strip_prefix("# branch.head "));
        // "(initial)" is also what it prints of a branch whose file is damaged: "(unknown)" is that one's name.
        let named = branch.filter(|b| !["(unknown)", "(detached)"].contains(b));
        let Some(branch) = named.filter(|_| told.text.lines().any(|l| l == "# branch.oid (initial)")) else { return Ok(None) };
        let reference = format!("refs/heads/{branch}");
        let (found, list) = self.listed(cwd, &reference).await?;
        let (kinds, out) = self.batch(cwd, &[&reference]).await?;
        if found.is_some() || kinds != [None] {
            return Ok(None);
        }
        for heard in [&told, &list, &out] {
            self.no(cwd, heard, ()).await?;
        }
        // That is one branch. What was committed on others, or before the file of this one was lost, is in the refs or
        // in the logs.
        let any = self.anew(cwd, &["rev-list", "--all", "--reflog", "--max-count=1"]).await?;
        match line(&any.text) {
            "" => self.no_about(cwd, &any, About::AnyCommit, Some(Place::Unborn)).await,
            sha if is_id(sha) => Ok(Some(Place::Adrift)),
            _ => Err(garbled(&any.text)),
        }
    }

    /// What a command prints that has nothing to say when there is nothing.
    async fn text(&self, cwd: &Path, args: &[&str]) -> Said<String> {
        let heard = self.ask(cwd, args).await?;
        if heard.text.is_empty() { self.no(cwd, &heard, String::new()).await } else { Ok(heard.text) }
    }

    async fn list(&self, cwd: &Path, args: &[&str]) -> Said<Vec<String>> {
        Ok(names(&self.text(cwd, args).await?))
    }

    /// Before every question about what is below what, for the "yes" too: with a part of the history missing, Git
    /// names more commits than there are between two, and another one as their common ancestor.
    fn history(&self, cwd: &Path) -> Said<()> {
        gate::whole_history(cwd).map_err(|words| NoAnswer { ended: Ended::Unsound, words })
    }
}

/// The questions.
impl Answers {
    /// Where the folder is in Git, with one command as long as it is on a commit.
    pub async fn place(&self, cwd: &Path) -> Said<Place> {
        let silent = match self.ask(cwd, &STANDING).await {
            Ok(Heard { text: out, complaint }) => {
                // From the end: only the folder can hold a line break of its own.
                let mut from_end = line(&out).rsplitn(3, '\n').map(|l| l.strip_suffix('\r').unwrap_or(l));
                return match (from_end.next(), from_end.next(), from_end.next()) {
                    (Some("HEAD"), Some(sha), Some(common)) if is_id(sha) => {
                        if Path::new(common).is_absolute() {
                            self.keep(
                                cwd,
                                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
                                &Heard { text: format!("{common}\n"), complaint },
                            );
                        }
                        Ok(Place::Detached { sha: sha.into() })
                    }
                    (Some(branch), Some(sha), Some(common))
                        if is_id(sha) && branch.starts_with("refs/heads/") && Path::new(common).is_absolute() =>
                    {
                        self.keep(
                            cwd,
                            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
                            &Heard { text: format!("{common}\n"), complaint },
                        );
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
        self.without_commit(cwd).await?.ok_or(silent)
    }

    /// Combines `place`, `in_work_tree` and `top` into one `rev-parse` for the common case of a branch
    /// work tree. Returns `Ok(None)` when the folder is not on a branch inside a work tree (or the
    /// output is not a simple 5-line answer), so the caller falls back to the individual questions.
    pub(crate) async fn target_place(&self, cwd: &Path) -> Said<Option<(Place, PathBuf)>> {
        const TARGET: [&str; 8] = [
            "rev-parse",
            "--path-format=absolute",
            "--git-common-dir",
            "--show-toplevel",
            "--is-inside-work-tree",
            "HEAD^{commit}",
            "--symbolic-full-name",
            "HEAD",
        ];
        let heard = match self.ask(cwd, &TARGET).await {
            Ok(heard) => heard,
            Err(silent) if silent.ended == Ended::Exited => return Ok(None),
            Err(silent) => return Err(silent),
        };
        let lines: Vec<&str> = line(&heard.text).split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
        let [common, top, inside, sha, branch] = lines.as_slice() else {
            return Ok(None);
        };
        if *inside != "true"
            || !is_id(sha)
            || !branch.starts_with("refs/heads/")
            || !Path::new(common).is_absolute()
            || !Path::new(top).is_absolute()
        {
            return Ok(None);
        }
        self.keep(
            cwd,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            &Heard { text: format!("{common}\n"), complaint: heard.complaint.clone() },
        );
        self.keep(cwd, &["rev-parse", "--show-toplevel"], &Heard { text: format!("{top}\n"), complaint: heard.complaint.clone() });
        self.keep(cwd, &["rev-parse", "--is-inside-work-tree"], &Heard { text: "true\n".into(), complaint: heard.complaint.clone() });
        self.keep(cwd, &STANDING, &Heard { text: format!("{common}\n{sha}\n{branch}\n"), complaint: heard.complaint });
        Ok(Some((Place::Branch { common: (*common).into(), branch: (*branch).into(), sha: (*sha).into() }, PathBuf::from(top))))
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

    /// Whether a "no" can be had in this project at all, found out with one that is certain: no object has this id.
    /// And whether it can be asked what is below what.
    pub async fn can_say_no(&self, cwd: &Path) -> Said<()> {
        self.history(cwd)?;
        let none = "0".repeat(40);
        if self.beside(cwd, &[&none], HEAD).await? == [None] { Ok(()) } else { Err(garbled(&none)) }
    }

    /// The commit the folder is at.
    pub async fn head(&self, cwd: &Path) -> Said<String> {
        let out = self.ask(cwd, &["rev-parse", "--verify", "HEAD^{commit}"]).await?.text;
        if is_id(line(&out)) { Ok(line(&out).into()) } else { Err(garbled(&out)) }
    }

    /// The commit a full ref (`refs/heads/…`) is at; `None` when there is no such ref.
    pub async fn tip(&self, cwd: &Path, reference: &str) -> Said<Option<String>> {
        let (found, out) = self.listed(cwd, reference).await?;
        match found {
            Some(sha) => Ok(Some(sha)),
            None if self.beside(cwd, &[reference], HEAD).await? == [None] => self.no_about(cwd, &out, About::Ref(reference), None).await,
            None => Err(garbled(&out.text)),
        }
    }

    /// Whether `tip` is `commit` or has it below.
    pub async fn contains(&self, cwd: &Path, tip: &str, commit: &str) -> Said<bool> {
        if self.given.is_some() && tip == commit && is_id(tip) {
            return Ok(true);
        }
        let without = format!("^{tip}");
        let args = ["rev-list", "--count", "--max-count=1", commit, &without, "--"];
        if self.earlier(cwd, &args).is_some() {
            return Ok(true);
        }
        self.history(cwd)?;
        // How many commits it has that are not below `tip`.
        let out = self.anew(cwd, &args).await?;
        match line(&out.text) {
            "0" => {
                self.keep(cwd, &args, &out);
                Ok(true)
            }
            // Also what it prints when a commit on the way cannot be read, without a word.
            "1" => {
                self.no(cwd, &out, ()).await?;
                let below = self.apart(cwd, tip, commit).await?;
                if below {
                    self.keep(cwd, &args, &out);
                }
                Ok(below)
            }
            _ => Err(garbled(&out.text)),
        }
    }

    /// [`Answers::contains`] by the first common commit, which is looked for from both sides.
    async fn apart(&self, cwd: &Path, tip: &str, commit: &str) -> Said<bool> {
        let silent = match self.anew(cwd, &["merge-base", tip, commit]).await {
            Ok(met) if line(&met.text) == commit => return Ok(true),
            Ok(met) if is_id(line(&met.text)) => return self.no(cwd, &met, false).await,
            Ok(met) => return Err(garbled(&met.text)),
            Err(silent) => silent,
        };
        if silent.ended != Ended::Exited {
            return Err(silent);
        }
        // None in common, which it has no print for. Counting reads all there is below both.
        let all = self.anew(cwd, &["rev-list", "--count", tip, commit, "--"]).await?;
        if line(&all.text).parse::<u64>().is_ok_and(|n| n > 1) { self.no(cwd, &all, false).await } else { Err(garbled(&all.text)) }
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
        // This one prints what is wrong: another type, or "missing".
        let (kinds, out) = self.batch(cwd, &open.iter().map(|(sha, _)| *sha).collect::<Vec<_>>()).await?;
        if let Some(at) = kinds.iter().position(Option::is_none) {
            return Err(NoAnswer::lost(open[at].0, &out.complaint, &silent.words));
        }
        if kinds.iter().any(|kind| kind.as_deref() != Some("commit")) { self.no(cwd, &out, false).await } else { Err(silent) }
    }

    /// The commit a name stands for, `None` when there is none. An id is one the kernel has seen.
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
        if is_id(name) {
            let (kinds, out) = self.batch(cwd, &[name]).await?;
            return match kinds[0].as_deref() {
                Some("tree" | "blob") => self.no(cwd, &out, None).await,
                Some(_) => Err(silent),
                None => Err(NoAnswer::lost(name, &out.complaint, &silent.words)),
            };
        }
        if self.beside(cwd, &[&spec], HEAD).await? != [None] {
            return Err(silent);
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
        self.history(cwd)?;
        let out = self.ask(cwd, &["merge-base", one, other]).await?.text;
        if is_id(line(&out)) { Ok(line(&out).into()) } else { Err(garbled(&out)) }
    }

    /// Every commit `to` has and `from` has not, at most `most`.
    pub async fn between(&self, cwd: &Path, from: &str, to: &str, most: usize) -> Said<Vec<String>> {
        if from == to {
            return Ok(vec![]);
        }
        self.history(cwd)?;
        let out = self.text(cwd, &["rev-list", &format!("--max-count={most}"), &format!("{from}..{to}"), "--"]).await?;
        if out.lines().all(is_id) { Ok(out.lines().map(str::to_string).collect()) } else { Err(garbled(&out)) }
    }

    /// The registered work tree that is the one looked for. That it is in the list needs nothing of the others; that
    /// it is not, all of them. An earlier list can confirm, for it told of every work tree; only a new one can refuse,
    /// for this one may have moved since.
    pub async fn work_tree(&self, cwd: &Path, is_it: &(dyn Fn(&WorkTree) -> bool + Send + Sync)) -> Said<Option<WorkTree>> {
        if let Some(list) = self.earlier(cwd, &WORK_TREES)
            && let Some(found) = Self::listed_trees(&list.text)?.into_iter().find(is_it)
        {
            return Ok(Some(found));
        }
        // While one is being made it would name half of it.
        let common = self.common_dir(cwd).await?;
        let turn = super::turn_for(common.as_deref()).await;
        let list = run_git(cwd, &WORK_TREES, self.limit, self.env.clone(), None).await.heard()?;
        let found = Self::listed_trees(&list.text)?.into_iter().find(is_it);
        if found.is_none() {
            // What it leaves out counts too.
            self.no_about(cwd, &list, About::Trees, ()).await?;
        }
        drop(turn);
        self.keep(cwd, &WORK_TREES, &list);
        Ok(found)
    }

    fn listed_trees(list: &str) -> Said<Vec<WorkTree>> {
        let mut found = Vec::new();
        for block in list.split("\0\0").filter(|b| !b.trim_matches('\0').is_empty()) {
            let fields = names(block);
            let after = |key: &str| fields.iter().find_map(|f| f.strip_prefix(key)).map(str::to_string);
            // One of a bare repository has no HEAD.
            let path = after("worktree ").ok_or_else(|| garbled(list))?;
            found.push(WorkTree { path, head: after("HEAD ").unwrap_or_default(), branch: after("branch ") });
        }
        // The one that was asked in is always in it.
        if found.is_empty() { Err(garbled(list)) } else { Ok(found) }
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
        self.history(cwd)?;
        let range = format!("{from}..{to}");
        let args = ["log", "--format=", "--name-only", "-z", "--no-renames", "--diff-merges=first-parent", &range, "--"];
        self.list(cwd, &args).await
    }

    /// As [`Answers::changed_on_the_way`], merges compared with every parent.
    pub async fn touched(&self, cwd: &Path, from: &str, to: &str) -> Said<Vec<String>> {
        if from == to {
            return Ok(vec![]);
        }
        self.history(cwd)?;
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
        self.list(
            cwd,
            &["--no-optional-locks", "diff", "--no-ext-diff", "--no-textconv", "--name-only", "-z", "--no-renames", "HEAD", "--"],
        )
        .await
    }

    /// The files Git does not know and does not ignore.
    pub async fn untracked(&self, cwd: &Path) -> Said<Vec<String>> {
        self.list(cwd, &["ls-files", "--others", "--exclude-standard", "-z", "--"]).await
    }

    /// Whether the index has this file.
    pub async fn is_tracked(&self, cwd: &Path, file: &str) -> Said<bool> {
        let out = self.text(cwd, &["--literal-pathspecs", "ls-files", "-z", "--", file]).await?;
        match names(&out).as_slice() {
            [] if self.beside(cwd, &[&format!(":0:{file}")], HEAD).await? == [None] => Ok(false),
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
        let plain = ["--no-ext-diff", "--no-textconv", "--no-color", "--unified=3"];
        let args = [&["--no-optional-locks", "--literal-pathspecs", "diff"][..], &plain, &["HEAD", "--", file]].concat();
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
        let out = self
            .text(cwd, &["--no-optional-locks", "diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--numstat", "-z", "HEAD"])
            .await?;
        let row = |row: String| {
            let mut parts = row.splitn(3, '\t');
            let (Some(more), Some(less), Some(file)) = (parts.next(), parts.next(), parts.next()) else { return Err(garbled(&out)) };
            Ok((more.parse().ok(), less.parse().ok(), file.to_string()))
        };
        names(&out).into_iter().map(row).collect()
    }

    /// `git diff --name-status -z HEAD`: the letter and the file.
    pub async fn kinds(&self, cwd: &Path) -> Said<HashMap<String, String>> {
        let out = self
            .text(cwd, &["--no-optional-locks", "diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--name-status", "-z", "HEAD"])
            .await?;
        let fields = names(&out);
        if fields.len() % 2 == 1 {
            return Err(garbled(&out));
        }
        Ok(fields.chunks(2).map(|pair| (pair[1].clone(), pair[0].clone())).collect())
    }

    /// The blob object id Git would store for `data` at `path` (applying `core.autocrlf`, `.gitattributes`,
    /// and clean filters), without writing to the object database.
    pub async fn hash_object(&self, cwd: &Path, path: &str, data: &[u8]) -> Said<String> {
        let out = self.raw(cwd, &["--no-optional-locks", "hash-object", "--stdin", "--path", path], Some(data)).await.heard()?;
        let id = line(&out.text);
        if is_id(id) { Ok(id.to_string()) } else { Err(garbled(&out.text)) }
    }

    /// As [`Answers::patch_of`], comparing against `from` instead of `HEAD`.
    pub async fn patch_of_from(&self, cwd: &Path, from: &str, file: &str) -> Said<String> {
        let plain = ["--no-ext-diff", "--no-textconv", "--no-color", "--unified=3"];
        let args = [&["--no-optional-locks", "--literal-pathspecs", "diff"][..], &plain, &[from, "--", file]].concat();
        let out = self.raw(cwd, &args, None).await;
        if out.code == Some(0) && !out.stdout.is_empty() {
            return Ok(out.stdout);
        }
        let heard = out.heard()?;
        self.no(cwd, &heard, heard.text.clone()).await
    }

    /// As [`Answers::line_counts`], comparing against `from` instead of `HEAD`.
    pub async fn line_counts_from(&self, cwd: &Path, from: &str) -> Said<Vec<(Option<i64>, Option<i64>, String)>> {
        let args = ["--no-optional-locks", "diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--numstat", "-z", from];
        let out = self.text(cwd, &args).await?;
        let row = |row: String| {
            let mut parts = row.splitn(3, '\t');
            let (Some(more), Some(less), Some(file)) = (parts.next(), parts.next(), parts.next()) else { return Err(garbled(&out)) };
            Ok((more.parse().ok(), less.parse().ok(), file.to_string()))
        };
        names(&out).into_iter().map(row).collect()
    }

    /// As [`Answers::kinds`], comparing against `from` instead of `HEAD`.
    pub async fn kinds_from(&self, cwd: &Path, from: &str) -> Said<HashMap<String, String>> {
        let args = ["--no-optional-locks", "diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--name-status", "-z", from];
        let out = self.text(cwd, &args).await?;
        let fields = names(&out);
        if fields.len() % 2 == 1 {
            return Err(garbled(&out));
        }
        Ok(fields.chunks(2).map(|pair| (pair[1].clone(), pair[0].clone())).collect())
    }

    /// The entries of the stash, the newest first: the id of each and the first line of its commit. For who knows that there
    /// is one: that none is listed is no answer.
    pub async fn stashes(&self, cwd: &Path) -> Said<Vec<(String, String)>> {
        let format = "--format=%H%x09%s";
        let args = ["log", "--walk-reflogs", "--no-patch", "--no-show-signature", "-z", format, "refs/stash", "--"];
        let out = self.anew(cwd, &args).await?.text;
        let row = |row: String| match row.split_once('\t') {
            Some((id, said)) if is_id(id) => Ok((id.to_string(), said.to_string())),
            _ => Err(garbled(&out)),
        };
        let found = names(&out).into_iter().map(row).collect::<Said<Vec<_>>>()?;
        if found.is_empty() { Err(garbled(&out)) } else { Ok(found) }
    }

    /// Every ref name under `prefix` (e.g. `refs/agentoffice/kept/<run>/`).
    pub async fn refs_under(&self, cwd: &Path, prefix: &str) -> Said<Vec<String>> {
        let out = self.anew(cwd, &["--no-optional-locks", "for-each-ref", "--format=%(refname)", prefix]).await?;
        let mut found = Vec::new();
        for row in out.text.lines() {
            if row.starts_with("refs/") {
                found.push(row.to_string());
            } else {
                return Err(garbled(&out.text));
            }
        }
        if !found.is_empty() {
            return Ok(found);
        }
        if self.beside(cwd, &[prefix], HEAD).await? == [None] {
            self.no_about(cwd, &out, About::Ref(prefix.trim_end_matches('/')), found).await
        } else {
            Err(garbled(&out.text))
        }
    }

    /// `git diff --raw -z` between two commits.
    pub async fn raw_changes(&self, cwd: &Path, from: &str, to: &str) -> Said<String> {
        if from == to {
            return Ok(String::new());
        }
        let args = ["diff", "--raw", "-z", "--no-abbrev", "--no-renames", "--no-ext-diff", "--no-textconv", from, to, "--"];
        self.text(cwd, &args).await
    }

    /// What is at `file` in a commit, `None` when nothing is.
    pub async fn entry(&self, cwd: &Path, commit: &str, file: &str) -> Said<Option<Entry>> {
        let out = self.text(cwd, &["--literal-pathspecs", "ls-tree", "-z", "--full-tree", commit, "--", file]).await?;
        let Some(row) = names(&out).into_iter().next() else {
            let there = self.beside(cwd, &[&format!("{commit}:{file}")], &format!("{commit}^{{commit}}")).await?;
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
            Some(entry) if entry.kind == "blob" => Ok(Some(self.ask(cwd, &["cat-file", "blob", &entry.id]).await?.text)),
            _ => Ok(None),
        }
    }

    /// Reads several Git settings in one `git config --list -z` call. Last entry wins per key, matching `config --get`.
    pub(crate) async fn settings(&self, cwd: &Path, keys: &[&str]) -> Said<HashMap<String, Option<String>>> {
        self.gate(cwd, About::Anything)?;
        let out = self.ask(cwd, &["config", "--list", "-z"]).await?;
        if !out.complaint.is_empty() {
            return Err(NoAnswer { ended: Ended::Exited, words: out.complaint });
        }
        let wanted: HashMap<String, &str> = keys.iter().map(|k| (k.to_ascii_lowercase(), *k)).collect();
        let mut found: HashMap<String, Option<String>> = keys.iter().map(|k| ((*k).to_string(), None)).collect();
        for entry in out.text.split('\0').filter(|e| !e.is_empty()) {
            let (raw_key, value) = match entry.split_once('\n') {
                Some((k, v)) => (k, v),
                None => (entry, ""),
            };
            if let Some(&orig) = wanted.get(&raw_key.to_ascii_lowercase()) {
                found.insert(orig.to_string(), (!value.is_empty()).then(|| value.to_string()));
            }
        }
        Ok(found)
    }

    /// A setting, `None` when it is not set.
    pub async fn setting(&self, cwd: &Path, key: &str) -> Said<Option<String>> {
        // In a repository Git does not take for one it reads the other settings only, and answers with those.
        self.gate(cwd, About::Anything)?;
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
