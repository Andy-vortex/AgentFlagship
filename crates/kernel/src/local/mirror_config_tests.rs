//! The settings of an internal copy are written in one go (`record_settings`): what git reads from
//! them, how many git processes an import starts, and what is left when writing them fails.

use std::cell::RefCell;
use std::process::{Command, Stdio};

use super::*;
use crate::local::scan::Native;
use crate::util;

type Hook = Box<dyn Fn(&Path, &str)>;

thread_local! {
    /// The git commands `run_git` started on this thread (a `tokio::test` stays on its own).
    static STARTED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// Run with the folder and the command's name just before it starts, and after it ended.
    static BEFORE: RefCell<Option<Hook>> = const { RefCell::new(None) };
    static AFTER: RefCell<Option<Hook>> = const { RefCell::new(None) };
}

fn name<'a>(args: &[&'a str]) -> &'a str {
    args.iter().find(|a| !a.starts_with("--")).copied().unwrap_or("")
}

pub(super) fn git_starts(cwd: &Path, args: &[&str]) {
    STARTED.with_borrow_mut(|list| list.push(name(args).to_string()));
    BEFORE.with_borrow(|hook| hook.iter().for_each(|run| run(cwd, name(args))));
}

pub(super) fn git_ended(cwd: &Path, args: &[&str]) {
    AFTER.with_borrow(|hook| hook.iter().for_each(|run| run(cwd, name(args))));
}

fn put(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

async fn import_plain(area: &Area) -> Result<Outcome, MirrorError> {
    import(area, &ScanOptions::v1(), &Native, None, &AtomicBool::new(false), &mut |_, _, _| {}).await
}

/// Everything `repo`'s own config holds, as git reads it, sorted: `key\nvalue` each.
fn listed(repo: &Path) -> Vec<Vec<u8>> {
    let mut cmd = Command::new("git");
    cmd.args(["config", "--local", "--list", "-z"]).current_dir(repo).stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let mut entries: Vec<Vec<u8>> = out.stdout.split(|b| *b == 0).filter(|e| !e.is_empty()).map(<[u8]>::to_vec).collect();
    entries.sort();
    entries
}

fn readable(entries: &[Vec<u8>]) -> Vec<String> {
    entries.iter().map(|e| String::from_utf8_lossy(e).into_owned()).collect()
}

/// A repository as `build` makes it, before its settings.
async fn fresh(area: &Area, name: &str) -> PathBuf {
    let repo = area.base().join(name);
    fs::create_dir_all(&repo).unwrap();
    run_git(&repo, &["init", "--quiet", "--template=", "--object-format=sha1", "--initial-branch=main", "."], SMALL_GIT_LIMIT)
        .await
        .unwrap();
    repo
}

/// The settings of a copy whose hooks folder is `hooks` and whose lists are `lists`;
/// `every_mirror_has_the_fixed_settings` holds `FIXED_CONFIG` itself.
fn settings<'a>(hooks: &'a str, lists: [&'a str; 2]) -> Vec<(&'a str, &'a str)> {
    let mut all = FIXED_CONFIG.to_vec();
    all.push(("core.hookspath", hooks));
    all.push(("core.excludesfile", lists[0]));
    all.push(("core.attributesfile", lists[1]));
    if cfg!(windows) {
        all.push(("core.filemode", "false"));
    }
    all
}

/// The way it was done before: a repository in which git itself wrote each setting.
async fn one_by_one(area: &Area) -> PathBuf {
    let repo = fresh(area, "old").await;
    for (key, value) in settings("to be replaced", ["to be replaced"; 2]) {
        git(&repo, &["config", "--local", key, value], SMALL_GIT_LIMIT).await.unwrap();
    }
    repo
}

/// What `old`, made by `one_by_one`, holds once git wrote `hooks` and `lists` too.
async fn as_git_writes(old: &Path, hooks: &str, lists: [&str; 2]) -> Vec<Vec<u8>> {
    git(old, &["config", "--local", "core.hookspath", hooks], SMALL_GIT_LIMIT).await.unwrap();
    git(old, &["config", "--local", "core.excludesfile", lists[0]], SMALL_GIT_LIMIT).await.unwrap();
    git(old, &["config", "--local", "core.attributesfile", lists[1]], SMALL_GIT_LIMIT).await.unwrap();
    listed(old)
}

// An import starts these git processes and no other; the settings take one, not one each.
#[tokio::test]
async fn an_import_starts_seven_git_processes() {
    let (user, data) = (util::test_dir("lm1-count-user"), util::test_dir("lm1-count-data"));
    put(&user.join("a.txt"), b"a");
    put(&user.join("b.txt"), b"b");
    let area = Area::new(&data.join("p1"), &user).unwrap();
    STARTED.take();
    import_plain(&area).await.unwrap();
    assert_eq!(STARTED.take(), ["init", "config", "add", "commit", "status", "ls-files", "rev-parse"]);
}

// Written at once, the config reads the same, entry by entry, as when git wrote each setting. What we write reads as
// it was given in any case; git 2.39.5 itself loses a return at the end, and is then nothing to compare with.
#[tokio::test]
async fn settings_written_at_once_read_as_if_git_had_written_each() {
    let (user, data) = (util::test_dir("lm1-same-user"), util::test_dir("lm1-same-data"));
    let area = Area::new(&data.join("p1"), &user).unwrap();
    let places = [
        r"C:\Users\someone\.agenthub\local\p1\mirror\.git\hooks",
        r"C:\with space\ two  spaces \hooks ",
        " starts with a space",
        "D:\\\u{4e2d}\u{6587}\\\u{1f600} e\u{301}\\hooks",
        r"C:\a#b\c;d\# e ; f",
        r#"/home/a "quoted" name/it's"#,
        r"C:\ends with a backslash\",
        r"C:\ends with two\\",
        r"\\server\share\new\table\bin",
        r"\\?\C:\long\path",
        r"\\?\UNC\server\share\path",
        "/tab\there/line\nbreak/return\r",
        "/[core]/a = b/$HOME/%(prefix)/~",
    ];
    let old = one_by_one(&area).await;
    let mut compared = 0;
    for (i, hooks) in places.into_iter().enumerate() {
        let before = as_git_writes(&old, hooks, ["ignores", "attributes"]).await;
        let repo = fresh(&area, &format!("new{i}")).await;
        record_settings(&area, &repo, &settings(hooks, ["ignores", "attributes"])).await.unwrap_or_else(|e| panic!("{hooks:?}: {e}"));
        let after = listed(&repo);
        let given = format!("core.hookspath\n{hooks}").into_bytes();
        assert!(after.contains(&given), "{hooks:?}: {:?}", readable(&after));
        if !before.contains(&given) {
            println!("not compared, this git does not keep it itself: {hooks:?}");
            continue;
        }
        compared += 1;
        assert_eq!(readable(&after), readable(&before), "{hooks:?}");
        assert_eq!(after, before, "{hooks:?}");
    }
    assert!(compared > 0, "this git kept none of them");
}

// The same for whole imports into data folders with such names.
#[tokio::test]
async fn an_import_into_a_folder_with_an_awkward_name_has_the_same_config() {
    let (user, data) = (util::test_dir("lm1-names-user"), util::test_dir("lm1-names-data"));
    put(&user.join("a.txt"), b"a");
    let mut names = vec!["with space", "\u{4e2d}\u{6587}", "a#b", "c;d", "it's [core] = x"];
    if cfg!(unix) {
        // Windows allows neither in a name.
        names.extend(["say \"hi\"", "ends with \\"]);
    }
    let old = one_by_one(&Area::new(&data.join("plain"), &user).unwrap()).await;
    for name in names {
        let area = Area::new(&data.join(name).join("p1"), &user).unwrap();
        import_plain(&area).await.unwrap_or_else(|e| panic!("{name}: {e}"));
        let mirror = area.mirror();
        let hooks = mirror.join(".git").join("agentoffice-no-hooks");
        assert!(hooks.is_absolute() && hooks.is_dir(), "{name}");
        let lists = ["agentoffice-no-ignores", "agentoffice-no-attributes"].map(|file| mirror.join(".git").join(file));
        assert!(lists.iter().all(|file| file.is_file()), "{name}");
        let before = as_git_writes(&old, hooks.to_str().unwrap(), lists.each_ref().map(|file| file.to_str().unwrap())).await;
        assert_eq!(readable(&listed(&mirror)), readable(&before), "{name}");
    }
}

// The check after writing: a setting that is missing, has another value or is there twice is named.
#[test]
fn a_setting_git_reads_otherwise_is_refused() {
    let want = [("core.eol", "lf"), ("core.hookspath", "C:\\a")];
    let check = |listed: &str| mirror_config::check(listed, &want);
    assert_eq!(check("core.bare\nfalse\0core.eol\nlf\0core.hookspath\nC:\\a\0"), Ok(()));
    for (listed, key) in [
        ("core.eol\nlf\0", "core.hookspath"),
        ("core.eol\nlf\0core.hookspath\nC:a\0", "core.hookspath"),
        ("core.eol\nlf\0core.hookspath\nC:\\a\0core.eol\ncrlf\0", "core.eol"),
        ("core.eol\0core.hookspath\nC:\\a\0", "core.eol"),
    ] {
        assert_eq!(check(listed), Err(format!("config: {key} was not recorded as written")), "{listed:?}");
    }
}

// Writing the settings fails, stops half-way or does not take: the import fails, leaves nothing
// behind and does not go on to the user's files; the next one works.
#[tokio::test]
async fn an_import_whose_settings_fail_leaves_nothing_and_can_be_done_again() {
    fn config(repo: &Path) -> PathBuf {
        repo.join(".git").join("config")
    }
    fn no_permission(repo: &Path, command: &str) {
        if command == "init" {
            let mut permissions = fs::metadata(config(repo)).unwrap().permissions();
            permissions.set_readonly(true);
            fs::set_permissions(config(repo), permissions).unwrap();
        }
    }
    fn cut_short(repo: &Path, command: &str) {
        if command == "config" {
            let text = fs::read_to_string(config(repo)).unwrap();
            // At the end of a line, where git finds nothing wrong with the file.
            let end = text[..text.len() / 2].rfind('\n').unwrap() + 1;
            fs::write(config(repo), &text[..end]).unwrap();
        }
    }
    fn overridden(repo: &Path, command: &str) {
        if command == "config" {
            let text = fs::read_to_string(config(repo)).unwrap();
            fs::write(config(repo), format!("{text}[core]\n\thookspath = hooks\n")).unwrap();
        }
    }
    let (user, data) = (util::test_dir("lm1-fail-user"), util::test_dir("lm1-fail-data"));
    put(&user.join("a.txt"), b"a");
    let area = Area::new(&data.join("p1"), &user).unwrap();
    type Case = (&'static str, bool, fn(&Path, &str), fn(&MirrorError) -> bool);
    let cases: [Case; 3] = [
        ("no permission", false, no_permission, |e| matches!(e, MirrorError::Io(_))),
        ("cut short", true, cut_short, |e| matches!(e, MirrorError::Git(_))),
        ("overridden", true, overridden, |e| matches!(e, MirrorError::Git(m) if m.contains("core.hookspath"))),
    ];
    for (case, before, spoil, expected) in cases {
        let slot = if before { &BEFORE } else { &AFTER };
        slot.set(Some(Box::new(spoil)));
        STARTED.take();
        let result = import_plain(&area).await;
        slot.set(None);
        let error = result.expect_err(case);
        assert!(expected(&error), "{case}: {error:?}");
        assert!(!STARTED.take().contains(&"add".to_string()), "{case}: went on");
        assert_eq!(fs::read_dir(area.base()).unwrap().count(), 0, "{case}: something is left");
    }
    import_plain(&area).await.unwrap();
    assert_eq!(fs::read(area.mirror().join("a.txt")).unwrap(), b"a");
}

// A copy in use gets a setting that git then reads otherwise: that is an error, not a copy set right.
#[tokio::test]
async fn a_setting_of_a_copy_in_use_is_read_back() {
    let (user, data) = (util::test_dir("dlv3-read-user"), util::test_dir("dlv3-read-data"));
    put(&user.join("a.txt"), b"a");
    let area = Area::new(&data.join("p1"), &user).unwrap();
    import_plain(&area).await.unwrap();
    let mirror = area.mirror();
    for (key, name, short) in [
        ("core.excludesfile", "agentoffice-no-ignores", "excludesFile"),
        ("core.attributesfile", "agentoffice-no-attributes", "attributesFile"),
    ] {
        git(&mirror, &["config", "--local", "--unset-all", key], SMALL_GIT_LIMIT).await.unwrap();
        AFTER.set(Some(Box::new(move |repo, command| {
            let config = repo.join(".git").join("config");
            let text = fs::read_to_string(&config).unwrap();
            // As soon as it is written, somebody else writes theirs.
            if command == "config" && text.contains(name) {
                fs::write(&config, format!("{text}[core]\n\t{short} = elsewhere\n")).unwrap();
            }
        })));
        let result = only_own_lists(&area).await;
        AFTER.set(None);
        assert!(matches!(&result, Err(MirrorError::Git(m)) if m.contains(key)), "{key}: {result:?}");
        only_own_lists(&area).await.unwrap();
    }
}

// Hooks, a filter and a git config of the user's folder are files like any other. And even with the
// filter defined and hooks in the copy's own default folder, put there as soon as it exists, neither
// the import nor a sync runs one.
#[tokio::test]
async fn nothing_from_the_users_folder_runs() {
    let (user, data) = (util::test_dir("lm1-hostile-user"), util::test_dir("lm1-hostile-data"));
    let ran = data.join("ran");
    let shell_path = ran.to_string_lossy().replace('\\', "/");
    let script = format!("#!/bin/sh\necho ran >> '{shell_path}'\ncat\n");
    let evil = format!(
        "[core]\n\tfsmonitor = \"echo ran >> '{shell_path}'\"\n[filter \"evil\"]\n\tclean = \"echo ran >> '{shell_path}'; cat\"\n\tsmudge = \"echo ran >> '{shell_path}'; cat\"\n\trequired = true\n"
    );
    let hooks = ["pre-commit", "commit-msg", "prepare-commit-msg", "post-commit", "post-index-change", "reference-transaction"];
    let install = move |dir: &Path| {
        for hook in hooks {
            put(&dir.join(hook), script.as_bytes());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(dir.join(hook), fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
    };
    install(&user.join("hooks"));
    install(&user.join(".githooks"));
    put(&user.join(".gitattributes"), b"* filter=evil text eol=crlf\n");
    put(&user.join(".gitconfig"), evil.as_bytes());
    put(&user.join("a.txt"), b"one\n");
    let filter: String = evil.split_once("[filter").map(|(_, rest)| format!("[filter{rest}")).unwrap();
    AFTER.set(Some(Box::new(move |repo, command| {
        // After the settings were read back: from here on every command could run them.
        if command == "config" {
            install(&repo.join(".git").join("hooks"));
            let config = repo.join(".git").join("config");
            let text = fs::read_to_string(&config).unwrap();
            fs::write(&config, format!("{text}{filter}")).unwrap();
        }
    })));
    let area = Area::new(&data.join("p1"), &user).unwrap();
    let imported = import_plain(&area).await;
    AFTER.set(None);
    assert_eq!(imported.unwrap().copied, 3 + 2 * hooks.len() as u64);
    assert!(listed(&area.mirror()).iter().any(|e| e.starts_with(b"filter.evil.clean\n")), "the filter was not there to run");
    assert!(area.mirror().join(".git/hooks/post-commit").is_file());
    assert!(!ran.exists(), "the import ran something");
    assert_eq!(fs::read(area.mirror().join("a.txt")).unwrap(), b"one\n");

    put(&user.join("a.txt"), b"changed\n");
    let synced = sync(&area, &ScanOptions::v1(), &Native, None, &AtomicBool::new(false), &mut |_, _, _| {}).await.unwrap();
    assert!(synced.committed);
    restore(&area, &area.mirror(), "HEAD").await.unwrap();
    assert!(!ran.exists(), "a sync or a reset ran something");
}
