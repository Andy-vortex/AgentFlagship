//! A folder that many tests start from, made once and copied for each of them. Above all a repository with its first
//! commit: half a dozen git commands that every test had to wait for, on a machine where each start of a program is
//! slow, and any of which could be the one that met its time limit while the machine stood still.
//!
//! Only what sets the scene is copied. The git commands a test is about are still started by that test.

use std::fs::{File, FileTimes, Metadata, Permissions};
use std::path::{Path, PathBuf};

use tokio::sync::OnceCell;

/// What `make` puts into an empty folder, and what it answered. A `static` of the test module that uses it.
pub(crate) struct Seed<T = ()>(OnceCell<(Vec<Entry>, T)>);

struct Entry {
    path: PathBuf,
    file: Option<(Vec<u8>, FileTimes, Permissions)>,
}

impl<T: Clone> Seed<T> {
    pub(crate) const fn new() -> Seed<T> {
        Seed(OnceCell::const_new())
    }

    /// Fills the folder `dir`, which is empty or not there yet. The first test that comes here runs `make` in a folder
    /// of its own; if that fails, so does the test, and the next one has to make it itself. Nothing in it may name the
    /// folder it was made in, as a linked work tree does.
    pub(crate) async fn copy_to(&self, dir: &Path, make: impl AsyncFnOnce(&Path) -> T) -> T {
        let (entries, answer) = self
            .0
            .get_or_init(|| async {
                let first = super::test_dir("seed");
                let answer = make(&first).await;
                (read(&first), answer)
            })
            .await;
        std::fs::create_dir_all(dir).unwrap();
        assert!(std::fs::read_dir(dir).unwrap().next().is_none(), "{} is not empty", dir.display());
        for Entry { path, file } in entries {
            let path = dir.join(path);
            let Some((bytes, times, permissions)) = file else {
                std::fs::create_dir(path).unwrap();
                continue;
            };
            std::fs::write(&path, bytes).unwrap();
            File::options().write(true).open(&path).unwrap().set_times(*times).unwrap();
            // Git keeps its objects read-only, so this comes last.
            std::fs::set_permissions(&path, permissions.clone()).unwrap();
        }
        answer.clone()
    }
}

/// Everything below `root`, each folder before what is in it.
fn read(root: &Path) -> Vec<Entry> {
    let (mut entries, mut folders) = (Vec::new(), vec![root.to_path_buf()]);
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let entry = entry.unwrap();
            let (path, about) = (entry.path(), entry.metadata().unwrap());
            assert!(about.is_dir() || about.is_file(), "a link cannot be copied: {}", path.display());
            let file = about.is_file().then(|| (std::fs::read(&path).unwrap(), times(&about), about.permissions()));
            entries.push(Entry { path: path.strip_prefix(root).unwrap().to_path_buf(), file });
            if about.is_dir() {
                folders.push(path);
            }
        }
    }
    entries
}

/// The times by which Git's index knows a file. With other ones it would take each file for one that may have changed,
/// and read it again. Elsewhere than on Windows there is a third time that nobody can set, so there it does read it.
fn times(about: &Metadata) -> FileTimes {
    let times = FileTimes::new().set_modified(about.modified().unwrap());
    #[cfg(windows)]
    let times = std::os::windows::fs::FileTimesExt::set_created(times, about.created().unwrap());
    times
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    use super::*;
    use crate::orchestrator::git_run::realpath;
    use crate::util::test_dir;
    use crate::worktree::{self, Git};

    async fn git(dir: &Path, args: &[&str]) -> String {
        let done: Git = worktree::git(dir, args).await;
        assert!(done.ok, "git {args:?}: {}\n{}", done.stderr, crate::process::git::tests::how_it_ended());
        done.stdout.trim().to_string()
    }

    /// What a test sees of a repository that was copied is what it would see of one git made there.
    #[tokio::test]
    async fn a_copied_repository_is_whole_clean_and_nobody_elses() {
        static SEED: Seed<String> = Seed::new();
        static MADE: AtomicUsize = AtomicUsize::new(0);
        let make = async |dir: &Path| {
            MADE.fetch_add(1, SeqCst);
            git(dir, &["init", "-q", "-b", "main"]).await;
            for (key, value) in [("user.name", "T"), ("user.email", "t@example.invalid"), ("commit.gpgsign", "false"), ("core.eol", "lf")] {
                git(dir, &["config", key, value]).await;
            }
            std::fs::create_dir(dir.join("ordner")).unwrap();
            std::fs::write(dir.join("ordner").join("说明.txt"), "a\n").unwrap();
            std::fs::write(dir.join("b.txt"), "b\n").unwrap();
            git(dir, &["add", "."]).await;
            git(dir, &["commit", "-q", "-m", "first"]).await;
            git(dir, &["rev-parse", "HEAD"]).await
        };
        let root = test_dir("seed-copies");
        let (one, two) = (root.join("one"), root.join("not yet").join("two"));
        let (first, second) = tokio::join!(SEED.copy_to(&one, make), SEED.copy_to(&two, make));
        assert_eq!((MADE.load(SeqCst), &first), (1, &second), "made once, whoever comes first");

        for dir in [&one, &two] {
            // Before any command that would bring the index up to date: the files are the ones it knows.
            #[cfg(windows)]
            assert_eq!(git(dir, &["diff-files", "--name-only"]).await, "");
            assert_eq!(git(dir, &["status", "--porcelain", "--ignored"]).await, "");
            assert_eq!(git(dir, &["rev-parse", "HEAD"]).await, first);
            assert_eq!(git(dir, &["symbolic-ref", "HEAD"]).await, "refs/heads/main");
            assert_eq!(git(dir, &["config", "--local", "core.eol"]).await, "lf");
            git(dir, &["fsck", "--strict", "--no-dangling"]).await;
            let common = git(dir, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).await;
            assert_eq!(realpath(Path::new(&common)).unwrap(), realpath(&dir.join(".git")).unwrap());
        }
        // A change of the same length is still seen, and stays in the copy it was made in.
        std::fs::write(one.join("b.txt"), "x\n").unwrap();
        assert_eq!(git(&one, &["status", "--porcelain"]).await, "M b.txt");
        git(&one, &["commit", "-q", "-a", "-m", "second"]).await;
        assert_eq!(git(&one, &["rev-parse", "HEAD~1"]).await, first);
        assert_eq!((git(&two, &["rev-parse", "HEAD"]).await, git(&two, &["status", "--porcelain"]).await), (second, String::new()));
    }
}
