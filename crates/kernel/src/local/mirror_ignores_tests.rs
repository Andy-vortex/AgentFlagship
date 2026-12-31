//! The ignore list and the attributes a user keeps for all their repositories do not reach the internal
//! copy, a new one or one of an older version: what a member writes there is listed whatever that list
//! says, and two members' conflicting edits conflict.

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

const LISTS: [(&str, &str); 2] = [("core.excludesFile", "agentoffice-no-ignores"), ("core.attributesFile", "agentoffice-no-attributes")];

/// The copy as a version before this setting left it.
async fn as_before(area: &Area) {
    let mirror = area.mirror();
    for (key, name) in LISTS {
        ask(&mirror, &["config", "--local", "--unset-all", key]).await;
        fs::remove_file(mirror.join(".git").join(name)).unwrap();
    }
}

async fn assert_own_list(area: &Area) {
    let mirror = area.mirror();
    for (key, name) in LISTS {
        let file = mirror.join(".git").join(name);
        // `--get-all`: there once.
        assert_eq!(PathBuf::from(ask(&mirror, &["config", "--local", "--get-all", key]).await), file);
        assert_eq!(fs::read(&file).unwrap(), b"", "{name} must be there and empty");
    }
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
    each_place("helper_entry", "ignore", "excludesFile", "*.log\n");
}

/// As `helper_entry`: something only the copy has, with a name that list hides.
#[tokio::test]
async fn aside_entry() {
    let Some(dir) = std::env::var_os(HELPER_DIR) else { return };
    let dir = PathBuf::from(dir);
    let user = dir.join("user");
    put(&user.join("a.txt"), b"a");
    put(&user.join("mine.log"), b"mine");
    let area = Area::new(&dir.join("data").join("p1"), &user).unwrap();
    import_plain(&area).await.unwrap();
    let (mirror, head) = (area.mirror(), ask(&area.mirror(), &["rev-parse", "HEAD"]).await);
    let kept = || {
        let all =
            fs::read_dir(area.base().join(aside::SET_ASIDE)).map(|all| all.map(|one| one.unwrap().path().join("sub/left.log")).collect());
        all.unwrap_or_else(|_| Vec::new()).iter().map(|file: &PathBuf| fs::read(file).unwrap()).collect::<Vec<_>>()
    };
    // By a restore alone, where nobody has given the copy a list of its own yet, and by a sync.
    as_before(&area).await;
    for many in 1..=2 {
        put(&mirror.join("sub/left.log"), b"only here");
        assert_eq!(new_files(&mirror).await, Vec::<String>::new(), "the global list does not hide it");
        if many == 1 {
            restore(&area, &mirror, "HEAD").await.unwrap();
        } else {
            put(&user.join("late.log"), b"late");
            assert!(sync_plain(&area).await.unwrap().committed);
            assert_own_list(&area).await;
        }
        assert!(!mirror.join("sub/left.log").exists());
        assert_eq!(kept(), vec![b"only here".to_vec(); many]);
    }
    // The copy itself is as ever: what the user has is in it, whatever its name.
    assert_eq!(ask(&mirror, &["ls-files"]).await, "a.txt\nlate.log\nmine.log");
    assert_ne!(ask(&mirror, &["rev-parse", "HEAD"]).await, head);
}

// Both at once: the user's own list does not reach the copy, and what it hides there is not cleared without a word.
#[tokio::test]
async fn what_a_global_ignore_list_hides_is_put_aside_too() {
    each_place("aside_entry", "ignore", "excludesFile", "*.log\n");
}

/// What two members' edits of the same line of `file` come to in `dir`: whether git says they conflict.
async fn conflicts(dir: &Path, file: &str) -> bool {
    const WHO: [&str; 6] = ["-c", "user.name=T", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"];
    let base = ask(dir, &["rev-parse", "HEAD"]).await;
    let name = file.replace('.', "-");
    for who in ["one", "two"] {
        ask(dir, &["checkout", "-q", "-b", &format!("{who}-{name}"), &base]).await;
        fs::write(dir.join(file), format!("{who}\n")).unwrap();
        ask(dir, &[&WHO[..], &["commit", "-q", "-a", "-m", who]].concat()).await;
    }
    let merged = worktree::git(dir, &[&WHO[..], &["merge", "--no-ff", "-m", "both", &format!("one-{name}")]].concat()).await;
    if !merged.ok {
        // It is the conflict that stopped it.
        assert_eq!(ask(dir, &["diff", "--name-only", "--diff-filter=U"]).await, file, "{merged:?}");
        ask(dir, &["merge", "--abort"]).await;
    }
    ask(dir, &["checkout", "-q", &base]).await;
    !merged.ok
}

/// The attributes git gives the two files, without those `info/attributes` takes away.
async fn attributes(dir: &Path) -> Vec<String> {
    let all = ask(dir, &["check-attr", "--all", "--", "a.txt", "b.md"]).await;
    all.lines().filter(|line| !line.ends_with(": unset")).map(str::to_string).collect()
}

/// As `helper_entry`, for a user whose attributes settle every conflict.
#[tokio::test]
async fn attributes_entry() {
    let Some(dir) = std::env::var_os(HELPER_DIR) else { return };
    let dir = PathBuf::from(dir);
    let user = dir.join("user");
    // They are really in force here: an ordinary repository never sees a conflict.
    let plain = dir.join("plain");
    for folder in [&user, &plain] {
        put(&folder.join("a.txt"), b"a\n");
        put(&folder.join("b.md"), b"b\n");
    }
    ask(&plain, &["init", "-q", "-b", "main"]).await;
    ask(&plain, &["add", "."]).await;
    let who = ["-c", "user.name=T", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"];
    ask(&plain, &[&who[..], &["commit", "-q", "-m", "first"]].concat()).await;
    let there = attributes(&plain).await.join("\n");
    for one in [
        "a.txt: merge: ours",
        "a.txt: eol: crlf",
        "a.txt: filter: evil",
        "a.txt: diff: evil",
        "a.txt: export-ignore: set",
        "b.md: merge: union",
    ] {
        assert!(there.contains(one), "{one} is not in force: {there}");
    }
    assert!(!conflicts(&plain, "a.txt").await && !conflicts(&plain, "b.md").await, "the attributes settle nothing here");

    let area = Area::new(&dir.join("data").join("p1"), &user).unwrap();
    import_plain(&area).await.unwrap();
    let tree = dir.join("tree");
    ask(&area.mirror(), &["worktree", "add", "-q", "-b", "member", tree.to_str().unwrap()]).await;
    assert_eq!(attributes(&tree).await, Vec::<String>::new(), "a new copy");
    assert!(conflicts(&tree, "a.txt").await && conflicts(&tree, "b.md").await, "a new copy settled a conflict");

    as_before(&area).await;
    assert!(attributes(&tree).await.contains(&"a.txt: merge: ours".to_string()), "an old copy lets the global attributes in");
    sync_plain(&area).await.unwrap();
    assert_own_list(&area).await;
    assert_eq!(attributes(&tree).await, Vec::<String>::new(), "an old copy after a sync");
}

// The same for the attributes a user gives files in all their repositories.
#[tokio::test]
async fn no_global_attributes_reach_the_copy() {
    let text = "* merge=ours eol=crlf filter=evil diff=evil export-ignore\n*.md merge=union -text\n";
    each_place("attributes_entry", "attributes", "attributesFile", text);
}

/// Runs `helper` once for each place git reads such a list from: its default ones (the file `name`) and
/// those `core.<key>` names; the list holds `text`.
fn each_place(helper: &str, name: &str, key: &str, text: &str) {
    let root = util::test_dir("dlv3-global");
    let mut rounds = Vec::new();
    for place in ["home default", "xdg default", "user config", "system config"] {
        let dir = root.join(place.replace(' ', "-"));
        let (home, xdg) = (dir.join("home"), dir.join("xdg"));
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&xdg).unwrap();
        let list = dir.join("my-list");
        let pointing = format!("[core]\n\t{key} = \"{}\"\n", list.to_string_lossy().replace('\\', "/"));
        let mut env: Vec<(&str, OsString)> = vec![("HOME", home.clone().into()), ("USERPROFILE", home.clone().into())];
        match place {
            "home default" => put(&home.join(".config/git").join(name), text.as_bytes()),
            "xdg default" => {
                put(&xdg.join("git").join(name), text.as_bytes());
                env.push(("XDG_CONFIG_HOME", xdg.into()));
            }
            _ => {
                put(&list, text.as_bytes());
                put(&dir.join("points"), pointing.as_bytes());
            }
        }
        // The driver that keeps our side, as people define it.
        let points = if place == "user config" { pointing.as_str() } else { "" };
        put(&home.join(".gitconfig"), format!("[merge \"ours\"]\n\tdriver = true\n{points}").as_bytes());
        env.push(if place == "system config" {
            ("GIT_CONFIG_SYSTEM", dir.join("points").into())
        } else {
            ("GIT_CONFIG_NOSYSTEM", "1".into())
        });
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args([&format!("local::mirror::ignores_tests::{helper}"), "--exact", "--test-threads=1"]);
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
    let (config, file) = (mirror.join(".git").join("config"), mirror.join(".git").join("agentoffice-no-ignores"));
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
    let file = area.mirror().join(".git").join("agentoffice-no-ignores");
    fs::write(&file, "*.log\n").unwrap();
    let mut permissions = fs::metadata(&file).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&file, permissions).unwrap();
    sync_plain(&area).await.unwrap();
    assert_own_list(&area).await;
}

// Rules in either of the two files would be in force: the settings lead git there.
#[tokio::test]
async fn rules_in_either_list_are_taken_out() {
    let (_user, _data, area) = setup("dlv3-rules");
    import_plain(&area).await.unwrap();
    for (_, name) in LISTS {
        let file = area.mirror().join(".git").join(name);
        fs::write(&file, "* merge=ours\n").unwrap();
        sync_plain(&area).await.unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "", "{name}");
    }
}

// One setting that is right says nothing about the other.
#[tokio::test]
async fn a_copy_with_one_setting_right_gets_the_other_too() {
    let (_user, _data, area) = setup("dlv3-one");
    import_plain(&area).await.unwrap();
    for (key, _) in LISTS {
        ask(&area.mirror(), &["config", "--local", key, "elsewhere"]).await;
        only_own_lists(&area).await.unwrap();
        assert_own_list(&area).await;
    }
}

// Not even an empty folder is ours to remove.
#[tokio::test]
async fn an_empty_folder_in_the_place_of_a_list_stays() {
    let (_user, _data, area) = setup("dlv3-empty-folder");
    import_plain(&area).await.unwrap();
    for (_, name) in LISTS {
        let file = area.mirror().join(".git").join(name);
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        let result = only_own_lists(&area).await;
        assert!(matches!(&result, Err(MirrorError::Blocked(why)) if why.contains(&*file.to_string_lossy())), "{name}: {result:?}");
        assert!(file.is_dir(), "{name}: the folder was removed");
        fs::remove_dir(&file).unwrap();
    }
}

// The words about a lock send the user to a file: only when it is there.
#[tokio::test]
async fn a_setting_refused_for_another_reason_is_not_put_down_to_a_lock() {
    let (_user, _data, area) = setup("dlv3-no-lock");
    import_plain(&area).await.unwrap();
    // Git refuses a key without a section.
    let result = set_config(&area.mirror(), "nosection", "x").await;
    assert!(matches!(&result, Err(MirrorError::Git(why)) if why.contains("nosection")), "{result:?}");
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
    let lock = mirror.join(".git").join("config.lock");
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
    let file = mirror.join(".git").join("agentoffice-no-ignores");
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
