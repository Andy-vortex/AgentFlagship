//! The ignore list a user keeps for all their repositories does not reach the internal copy: what a
//! member writes there is listed whatever that list says, in new copies and in those of older versions.

use std::ffi::OsString;
use std::process::{Command, Stdio};

use super::*;
use crate::local::scan::Native;
use crate::util;

const HELPER_DIR: &str = "AF_KERNEL_TEST_GLOBAL_IGNORES_DIR";

fn put(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

async fn import_plain(area: &Area) -> Result<Outcome, MirrorError> {
    import(area, &ScanOptions::v1(), &Native, None, &AtomicBool::new(false), &mut |_, _, _| {}).await
}

async fn sync_plain(area: &Area) -> Result<Outcome, MirrorError> {
    sync(area, &ScanOptions::v1(), &Native, None, &AtomicBool::new(false), &mut |_, _, _| {}).await
}

fn setup(label: &str) -> (util::TestDir, util::TestDir, Area) {
    let (user, data) = (util::test_dir(&format!("{label}-user")), util::test_dir(&format!("{label}-data")));
    put(&user.join("a.txt"), b"a");
    let area = Area::new(&data.join("p1"), &user).unwrap();
    (user, data, area)
}

/// The kernel's own git: what the orchestrator asks to find a member's new files.
async fn new_files(dir: &Path) -> Vec<String> {
    let mut found = worktree::Answers::within(SMALL_GIT_LIMIT).untracked(dir).await.unwrap();
    found.sort();
    found
}

async fn ask(dir: &Path, args: &[&str]) -> String {
    let out = worktree::git(dir, args).await;
    assert!(out.ok, "git {args:?}: {out:?}");
    out.stdout.trim_end().to_string()
}

/// The copy as a version before this setting left it.
async fn as_before(area: &Area) {
    let mirror = area.mirror();
    ask(&mirror, &["config", "--local", "--unset-all", "core.excludesFile"]).await;
    fs::remove_file(mirror.join(".git").join("agentoffice-no-ignores")).unwrap();
}

async fn assert_own_list(area: &Area) {
    let mirror = area.mirror();
    let file = mirror.join(".git").join("agentoffice-no-ignores");
    // `--get-all`: there once.
    assert_eq!(PathBuf::from(ask(&mirror, &["config", "--local", "--get-all", "core.excludesFile"]).await), file);
    assert_eq!(fs::read(&file).unwrap(), b"", "it must be there and empty");
}

/// Runs in a child test process that the test below started as a user with a global ignore list of
/// `*.log`; without its folder variable it does nothing.
#[tokio::test]
async fn helper_entry() {
    let Some(dir) = std::env::var_os(HELPER_DIR) else { return };
    let dir = PathBuf::from(dir);
    // The list is really in force here: an ordinary repository hides the file.
    let plain = dir.join("plain");
    fs::create_dir_all(&plain).unwrap();
    ask(&plain, &["init", "-q", "-b", "main"]).await;
    put(&plain.join("new.txt"), b"1");
    put(&plain.join("notes.log"), b"1");
    assert_eq!(new_files(&plain).await, ["new.txt"], "the global ignore list is not in force");

    let user = dir.join("user");
    put(&user.join("a.txt"), b"a");
    let area = Area::new(&dir.join("data").join("p1"), &user).unwrap();
    import_plain(&area).await.unwrap();
    assert_own_list(&area).await;
    // A member works in a work tree of the copy.
    let tree = dir.join("tree");
    ask(&area.mirror(), &["worktree", "add", "-q", "-b", "member", tree.to_str().unwrap()]).await;
    put(&tree.join("src/new.txt"), b"1");
    put(&tree.join("src/notes.log"), b"paid notes");
    // The project's own list still counts.
    put(&tree.join("node_modules/x.js"), b"1");
    let both = ["src/new.txt", "src/notes.log"];
    assert_eq!(new_files(&tree).await, both, "a new copy");

    as_before(&area).await;
    assert_eq!(new_files(&tree).await, ["src/new.txt"], "an old copy lets the global list in");
    // Left in the copy itself, and hidden so far: the sync sees it at once and clears it away.
    put(&area.mirror().join("left.log"), b"1");
    let synced = sync_plain(&area).await.unwrap();
    assert!(synced.repaired && !synced.committed && !area.mirror().join("left.log").exists(), "{synced:?}");
    assert_own_list(&area).await;
    assert_eq!(new_files(&tree).await, both, "an old copy after a sync");
}

// Each place git reads a user's own ignore list from: neither reaches the copy, and git no longer looks
// at its default places once the copy has a list of its own. The homes are folders of this test.
#[tokio::test]
async fn no_global_ignore_list_reaches_the_copy() {
    let root = util::test_dir("dlv3-global");
    let mut rounds = Vec::new();
    for place in ["home default", "xdg default", "user config", "system config"] {
        let dir = root.join(place.replace(' ', "-"));
        let (home, xdg) = (dir.join("home"), dir.join("xdg"));
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&xdg).unwrap();
        let list = dir.join("my-ignores");
        let pointing = format!("[core]\n\texcludesFile = \"{}\"\n", list.to_string_lossy().replace('\\', "/"));
        let mut env: Vec<(&str, OsString)> = vec![("HOME", home.clone().into()), ("USERPROFILE", home.clone().into())];
        match place {
            "home default" => put(&home.join(".config/git/ignore"), b"*.log\n"),
            "xdg default" => {
                put(&xdg.join("git/ignore"), b"*.log\n");
                env.push(("XDG_CONFIG_HOME", xdg.into()));
            }
            _ => {
                put(&list, b"*.log\n");
                put(&home.join(if place == "user config" { ".gitconfig" } else { "system" }), pointing.as_bytes());
            }
        }
        env.push(if place == "system config" {
            ("GIT_CONFIG_SYSTEM", home.join("system").into())
        } else {
            ("GIT_CONFIG_NOSYSTEM", "1".into())
        });
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["local::mirror::ignores_tests::helper_entry", "--exact", "--test-threads=1"]);
        for name in ["XDG_CONFIG_HOME", "GIT_CONFIG_GLOBAL", "GIT_CONFIG_SYSTEM", "GIT_CONFIG_NOSYSTEM"] {
            command.env_remove(name);
        }
        command.env(HELPER_DIR, &dir).envs(env).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        rounds.push((place, command.spawn().unwrap()));
    }
    // All of them end before the first assertion, so none is left behind by a failure.
    let ended: Vec<_> = rounds.into_iter().map(|(place, child)| (place, child.wait_with_output().unwrap())).collect();
    for (place, out) in ended {
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && text.contains("1 passed"), "{place}: {text}");
    }
}

// The setting is put right whatever is there in its place, and what is right is not written again.
#[tokio::test]
async fn a_copy_gets_its_own_list_back() {
    let (_user, _data, area) = setup("dlv3-back");
    import_plain(&area).await.unwrap();
    let mirror = area.mirror();
    let (config, file) = (mirror.join(".git/config"), mirror.join(".git/agentoffice-no-ignores"));
    let written = |path: &Path| fs::metadata(path).unwrap().modified().unwrap();
    let (before, times) = (fs::read(&config).unwrap(), (written(&config), written(&file)));
    sync_plain(&area).await.unwrap();
    assert_eq!((fs::read(&config).unwrap(), written(&config), written(&file)), (before, times.0, times.1), "written for nothing");

    as_before(&area).await;
    sync_plain(&area).await.unwrap();
    assert_own_list(&area).await;
    // Two others, and rules in our own file.
    ask(&mirror, &["config", "--local", "core.excludesFile", "elsewhere"]).await;
    ask(&mirror, &["config", "--local", "--add", "core.excludesFile", "elsewhere-too"]).await;
    fs::write(&file, "*.log\n").unwrap();
    sync_plain(&area).await.unwrap();
    assert_own_list(&area).await;
    // The other settings are as they were.
    assert_eq!(ask(&mirror, &["config", "--local", "--get", "core.autocrlf"]).await, "false");
    assert_eq!(ask(&mirror, &["config", "--local", "--get", "core.hooksPath"]).await, mirror.join(".git").join(NO_HOOKS).to_string_lossy());
}

// A file of our own that somebody wrote to and made read-only is put right without a word.
#[tokio::test]
async fn a_read_only_list_is_emptied() {
    let (_user, _data, area) = setup("dlv3-readonly");
    import_plain(&area).await.unwrap();
    let file = area.mirror().join(".git/agentoffice-no-ignores");
    fs::write(&file, "*.log\n").unwrap();
    let mut permissions = fs::metadata(&file).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&file, permissions).unwrap();
    sync_plain(&area).await.unwrap();
    assert_own_list(&area).await;
}

// An old copy that cannot be given the setting is an error, never a copy that passes for up to date.
#[tokio::test]
async fn a_list_that_cannot_be_set_stops_the_sync() {
    let (user, _data, area) = setup("dlv3-fails");
    let first = import_plain(&area).await.unwrap();
    let mirror = area.mirror();
    put(&user.join("a.txt"), b"changed");

    // Somebody else holds git's lock on the config.
    as_before(&area).await;
    let lock = mirror.join(".git/config.lock");
    put(&lock, b"");
    let error = sync_plain(&area).await.unwrap_err();
    // Its name and what to do; whose lock it is cannot be told, so it stays.
    assert!(
        matches!(&error, MirrorError::Blocked(why) if why.contains(&*lock.to_string_lossy()) && why.contains("删掉这个锁文件")),
        "{error:?}"
    );
    assert!(lock.is_file(), "somebody else's lock was removed");
    assert_eq!(ask(&mirror, &["rev-parse", "HEAD"]).await, first.head, "the sync went on");
    fs::remove_file(&lock).unwrap();

    // The file itself cannot be written: a folder has its name.
    let file = mirror.join(".git/agentoffice-no-ignores");
    fs::remove_file(&file).unwrap();
    put(&file.join("inside"), b"");
    let error = sync_plain(&area).await.unwrap_err();
    assert!(
        matches!(&error, MirrorError::Blocked(why) if why.contains(&*file.to_string_lossy()) && why.contains("移走或删掉")),
        "{error:?}"
    );
    assert!(file.join("inside").is_file(), "the folder in its place was removed");
    assert_eq!(ask(&mirror, &["rev-parse", "HEAD"]).await, first.head, "the sync went on");
    fs::remove_dir_all(&file).unwrap();

    assert!(sync_plain(&area).await.unwrap().committed);
    assert_own_list(&area).await;
}
