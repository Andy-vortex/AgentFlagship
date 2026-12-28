//! The coverage of a review diff and the integrity blocks of an unreadable one (`splitDiff`,
//! `matchesDiff`, `readableDiff`, `collectDiff` of coverage.ts). Blocks are integrity evidence
//! only: complete blocks never stand in for a full review.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::review::MAX_REVIEW_DIFF_BYTES;
use crate::process::{self, Env, Output};
use crate::util;
use crate::worktree::{Answers, Ended, NoAnswer};

/// Bytes per integrity block.
pub const CHUNK: usize = 32 * 1024;
/// The most bytes any one git output may have (`maxBuffer` of coverage.ts).
pub const LIMIT: usize = 4 * 1024 * 1024;
/// The most files an inventory lists.
const MAX_FILES: usize = 2000;
const GIT_LIMIT: Duration = Duration::from_secs(15);
const DIFF_ARGS: [&str; 8] =
    ["diff", "--src-prefix=a/", "--dst-prefix=b/", "--no-ext-diff", "--no-textconv", "--no-color", "--submodule=short", "--find-renames"];

/// One `DiffBlock`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub sha: String,
    pub index: usize,
    pub bytes: usize,
    pub digest: String,
    pub files: Vec<usize>,
}

impl Block {
    pub fn to_json(&self) -> Value {
        json!({"sha": self.sha, "index": self.index, "bytes": self.bytes, "digest": self.digest, "files": self.files})
    }
}

/// The byte offsets of every `diff --git ` line: at the start of the data or after a line feed or a
/// carriage return, as the TypeScript kernel's `/^diff --git /gm` finds them on the Latin-1 view.
fn file_starts(data: &[u8]) -> Vec<usize> {
    const HEAD: &[u8] = b"diff --git ";
    let mut starts = Vec::new();
    let mut i = 0;
    while i + HEAD.len() <= data.len() {
        let line_start = i == 0 || matches!(data[i - 1], b'\n' | b'\r');
        if line_start && data[i..].starts_with(HEAD) {
            starts.push(i);
            i += HEAD.len();
        } else {
            i += 1;
        }
    }
    starts
}

/// `splitDiff`: 32 KiB blocks, each with a digest bound to the candidate and its position, and the
/// files (inventory indexes) whose diff overlaps it.
pub fn split_diff(sha: &str, data: &[u8]) -> Vec<Block> {
    let starts = file_starts(data);
    let mut blocks = Vec::new();
    let mut first = 0;
    let mut i = 0;
    while i < data.len() {
        let part = &data[i..(i + CHUNK).min(data.len())];
        let index = blocks.len();
        let mut hash = Sha256::new();
        hash.update(serde_json::to_string(&json!([sha, index])).unwrap_or_default().as_bytes());
        hash.update(part);
        let digest = util::hex(&hash.finalize());
        while first + 1 < starts.len() && starts[first + 1] <= i {
            first += 1;
        }
        let files: Vec<usize> = (first..starts.len()).take_while(|&j| starts[j] < i + part.len()).collect();
        blocks.push(Block { sha: sha.into(), index, bytes: part.len(), digest, files });
        i += CHUNK;
    }
    blocks
}

/// `matchesDiff`: the blocks are exactly the ones `data` splits into, in order, for this candidate.
pub fn matches_diff(sha: &str, data: &[u8], blocks: &[Block]) -> bool {
    let expected = split_diff(sha, data);
    !expected.is_empty()
        && expected.len() == blocks.len()
        && expected.iter().zip(blocks).enumerate().all(|(i, (want, got))| {
            got.sha == sha && got.index == i && got.bytes == want.bytes && got.digest == want.digest && got.files == want.files
        })
}

/// `readableDiff`: small enough for the reviewer, valid UTF-8, and no binary, submodule or LFS
/// pointer lines (line starts as JavaScript's multiline `^` sees them).
pub fn readable_diff(data: &[u8]) -> bool {
    if data.is_empty() || data.len() > MAX_REVIEW_DIFF_BYTES {
        return false;
    }
    let Ok(text) = std::str::from_utf8(data) else { return false };
    let unreadable = regex::Regex::new(
        r"(?:^|[\n\r\x{2028}\x{2029}])(?:Binary files [^\n\r\x{2028}\x{2029}]* differ|Submodule |[+-]Subproject commit |[ +]version https://git-lfs\.github\.com/spec/v1)",
    )
    .expect("valid pattern");
    !unreadable.is_match(text)
}

/// Whether unreadable diffs get integrity blocks: `AF_SHADOW_DIFF` is read on every review and
/// only `0` turns them off.
pub fn shadow_enabled() -> bool {
    std::env::var("AF_SHADOW_DIFF").map_or(true, |v| v != "0")
}

/// Why a difference was not read.
enum Unread {
    /// Git gave no answer: nothing is known about the difference.
    Silent(NoAnswer),
    /// It is larger than [`LIMIT`], or not what a review can go by.
    Unfit,
}

/// What [`collect`] found.
pub struct Collected {
    pub coverage: Value,
    /// The difference, empty unless it can be read as a whole.
    pub text: String,
    pub truncated: bool,
    /// Set when git gave no answer: then the difference is neither known to be missing nor to be too large.
    pub silent: Option<NoAnswer>,
}

/// Runs `git diff` with its output written to a file and returns the file's bytes: the exact bytes
/// git produced, which a decoded pipe would not keep.
async fn diff_bytes(cwd: &Path, args: &[&str]) -> Result<Vec<u8>, Unread> {
    let file: PathBuf = std::env::temp_dir().join(format!("af-diff-{}", util::uuid_prefix(16)));
    let mut argv = vec!["-c".to_string(), "core.fsmonitor=false".into(), args[0].to_string(), format!("--output={}", file.display())];
    argv.extend(args[1..].iter().map(|a| a.to_string()));
    let spec = process::git::spec(argv, Env::Worker(vec![("GIT_TERMINAL_PROMPT".into(), Some("0".into()))]))
        .cwd(cwd)
        .time_limit(GIT_LIMIT)
        .output(Output::Capture(64 * 1024));
    let data = match process::run(spec).await {
        Ok(done) if done.success() => match std::fs::metadata(&file) {
            Ok(meta) if meta.len() <= LIMIT as u64 => std::fs::read(&file).map_err(|_| Unread::Unfit),
            _ => Err(Unread::Unfit),
        },
        Ok(done) => Err(Unread::Silent(NoAnswer { ended: Ended::of(&done), words: done.stderr.trim().into() })),
        Err(e) => Err(Unread::Silent(NoAnswer { ended: Ended::of_start(&e), words: String::new() })),
    };
    let _ = std::fs::remove_file(&file);
    data
}

/// The parts of `collectDiff` that read git, so a test can run them with the blocks on or off.
pub async fn collect(cwd: &Path, base: &str, sha: &str, constraints: Vec<String>, shadow: bool) -> Collected {
    let mut coverage = Map::new();
    coverage.insert("sha".into(), json!(sha));
    coverage.insert("files".into(), json!([]));
    coverage.insert("inventoryComplete".into(), json!(false));
    coverage.insert("readable".into(), json!(false));
    coverage.insert("blocks".into(), json!([]));
    coverage.insert("expected".into(), json!(0));
    coverage.insert("constraints".into(), json!(constraints));
    let (text, silent) = match inventory(cwd, base, sha, &mut coverage, shadow).await {
        Ok(text) => (text, None),
        Err(Unread::Silent(silent)) => (String::new(), Some(silent)),
        Err(Unread::Unfit) => (String::new(), None),
    };
    let truncated = coverage["readable"] != true;
    Collected { coverage: Value::Object(coverage), text, truncated, silent }
}

/// Fills `coverage` as far as git answers; an error stops it where the TypeScript kernel's `throw`
/// would: a partial inventory stays, but cannot authorize a review.
async fn inventory(cwd: &Path, base: &str, sha: &str, coverage: &mut Map<String, Value>, shadow: bool) -> Result<String, Unread> {
    let mut numstat: Vec<&str> = DIFF_ARGS.to_vec();
    numstat.extend(["--numstat", "-z", base, sha, "--"]);
    let raw = diff_bytes(cwd, &numstat).await?;
    let tree = Answers::within(GIT_LIMIT).sizes(cwd, sha).await.map_err(|silent| match silent.ended {
        // A list too long to be kept ends like this too.
        Ended::Exited => Unread::Unfit,
        _ => Unread::Silent(silent),
    })?;
    if tree.len() > LIMIT {
        return Err(Unread::Unfit);
    }
    // Path → size; a submodule has no size.
    let mut sizes: HashMap<String, Option<u64>> = HashMap::new();
    let blob = regex::Regex::new(r"^\d+ blob \w+ +(\d+)\t([\s\S]+)$").expect("valid pattern");
    for line in tree.split('\0') {
        if let Some(c) = blob.captures(line) {
            sizes.insert(c[2].to_string(), c[1].parse().ok());
        } else if line.contains(" commit ") {
            sizes.insert(line[line.find('\t').map_or(line.len(), |i| i + 1)..].to_string(), None);
        }
    }
    let raw_text = String::from_utf8_lossy(&raw);
    let records: Vec<&str> = raw_text.split('\0').collect();
    let row = regex::Regex::new(r"^([\d-]+)\t([\d-]+)\t([\s\S]*)$").expect("valid pattern");
    let mut pos = 0;
    while pos + 1 < records.len() {
        let c = row.captures(records[pos]);
        pos += 1;
        let files = coverage["files"].as_array().map_or(0, Vec::len);
        let c = c.filter(|_| files < MAX_FILES).ok_or(Unread::Unfit)?;
        let renamed = c[3].is_empty();
        let from = if renamed {
            pos += 1;
            records.get(pos - 1).map(|f| f.to_string())
        } else {
            None
        };
        let name = if renamed {
            pos += 1;
            records.get(pos - 1).copied().unwrap_or_default().to_string()
        } else {
            c[3].to_string()
        };
        if name.is_empty() {
            return Err(Unread::Unfit);
        }
        let mut file = Map::new();
        file.insert("name".into(), json!(name));
        if let Some(f) = from {
            file.insert("from".into(), json!(f));
        }
        if let Some(Some(bytes)) = sizes.get(&name) {
            file.insert("bytes".into(), json!(bytes));
        }
        file.insert("removed".into(), json!(!sizes.contains_key(&name)));
        file.insert("binary".into(), json!(&c[1] == "-"));
        if let Some(list) = coverage.get_mut("files").and_then(Value::as_array_mut) {
            list.push(Value::Object(file));
        }
    }
    let files = coverage["files"].as_array().cloned().unwrap_or_default();
    let complete = !files.is_empty() && std::str::from_utf8(&raw).is_ok();
    coverage.insert("inventoryComplete".into(), json!(complete));
    let mut full: Vec<&str> = DIFF_ARGS.to_vec();
    full.extend([base, sha, "--"]);
    let data = diff_bytes(cwd, &full).await?;
    coverage.insert("bytes".into(), json!(data.len()));
    coverage.insert("expected".into(), json!(data.len().div_ceil(CHUNK)));
    let readable = complete && !files.iter().any(|f| f["binary"] == true) && readable_diff(&data);
    coverage.insert("readable".into(), json!(readable));
    if readable {
        return Ok(String::from_utf8(data).unwrap_or_default());
    }
    if shadow {
        let blocks = split_diff(sha, &data);
        let last_file = blocks.last().and_then(|b| b.files.last().copied());
        if last_file.is_some_and(|l| l + 1 == files.len()) && matches_diff(sha, &data, &blocks) {
            coverage.insert("blocks".into(), json!(blocks.iter().map(Block::to_json).collect::<Vec<_>>()));
        }
    }
    Ok(String::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readable_diffs_stop_at_exactly_64_kib() {
        // AF14 of acceptance.test.ts: the byte boundary.
        for n in [65535usize, 65536, 65537] {
            assert_eq!(readable_diff(&vec![b'A'; n]), n <= 65536, "{n} bytes");
        }
        assert!(!readable_diff(b""));
        assert!(!readable_diff(&[b'd', 0xff, b'\n']), "invalid UTF-8");
        for line in
            ["Binary files a/x and b/x differ", "Submodule s 1..2", "+Subproject commit abc", " version https://git-lfs.github.com/spec/v1"]
        {
            assert!(!readable_diff(format!("diff --git a/x b/x\n{line}\n").as_bytes()), "{line}");
            assert!(!readable_diff(format!("diff --git a/x b/x\r{line}\n").as_bytes()), "after CR: {line}");
            assert!(readable_diff(format!("diff --git a/x b/x\n+x {line}\n").as_bytes()), "mid-line: {line}");
        }
    }

    #[test]
    fn missing_foreign_swapped_extra_or_damaged_blocks_never_match() {
        // AF15 of acceptance.test.ts.
        let mut data = vec![b'A'; 65537];
        let blocks = split_diff("A", &data);
        assert_eq!(blocks.iter().map(|b| b.bytes).collect::<Vec<_>>(), [CHUNK, CHUNK, 1]);
        assert!(matches_diff("A", &data, &blocks));
        let changed = [
            blocks[1..].to_vec(),
            vec![blocks[1].clone(), blocks[0].clone(), blocks[2].clone()],
            [vec![split_diff("B", &data)[0].clone()], blocks[1..].to_vec()].concat(),
            [blocks.clone(), vec![blocks[2].clone()]].concat(),
        ];
        for list in changed {
            assert!(!matches_diff("A", &data, &list));
        }
        data[0] += 1;
        assert!(!matches_diff("A", &data, &blocks));
        assert!(!matches_diff("A", b"", &[]), "no data has no blocks to match");
    }

    #[test]
    fn a_block_digest_binds_the_candidate_and_the_position() {
        let data = b"diff --git a/x b/x\n+1\n";
        let block = &split_diff("abc", data)[0];
        let mut hash = Sha256::new();
        hash.update(br#"["abc",0]"#);
        hash.update(data);
        assert_eq!(block.digest, util::hex(&hash.finalize()));
        assert_eq!((block.index, block.bytes, block.files.clone()), (0, data.len(), vec![0]));
    }

    #[test]
    fn each_block_lists_the_files_whose_diff_overlaps_it() {
        let mut data = b"diff --git a/a b/a\n".to_vec();
        data.extend(vec![b'+'; CHUNK]);
        data.extend(b"\ndiff --git a/b b/b\n+b\rdiff --git a/c b/c\n");
        data.extend(vec![b'+'; CHUNK]);
        data.extend(b"\nx diff --git a/no b/no\n");
        let starts = file_starts(&data);
        assert_eq!(starts.len(), 3, "a header after CR counts, one mid-line does not");
        let blocks = split_diff("s", &data);
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0].files, [0]);
        assert_eq!(blocks[1].files, [0, 1, 2]);
        assert_eq!(blocks[2].files, [2]);
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn commit(dir: &Path) -> String {
        git(dir, &["add", "-A"]);
        git(dir, &["-c", "user.name=Fixture", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false", "commit", "-qm", "t"]);
        git(dir, &["rev-parse", "HEAD"])
    }

    fn repo(label: &str) -> util::TestDir {
        let dir = util::test_dir(label);
        git(&dir, &["init", "-q"]);
        git(&dir, &["config", "core.autocrlf", "false"]);
        dir
    }

    #[tokio::test]
    async fn an_unreadable_diff_gets_blocks_a_test_can_recompute() {
        let dir = repo("coverage-blocks");
        std::fs::write(dir.join("README.md"), "# x\n").unwrap();
        let base = commit(&dir);
        std::fs::write(dir.join("api.txt"), "new data\n".repeat(8100)).unwrap();
        let sha = commit(&dir);
        let Collected { coverage, text, truncated, .. } = collect(&dir, &base, &sha, vec!["a → b".into()], true).await;
        assert!(truncated && text.is_empty());
        assert_eq!((coverage["readable"].clone(), coverage["inventoryComplete"].clone()), (json!(false), json!(true)));
        assert_eq!(coverage["files"], json!([{"name": "api.txt", "bytes": 72900, "removed": false, "binary": false}]));
        assert_eq!(coverage["constraints"], json!(["a → b"]));
        let blocks = coverage["blocks"].as_array().unwrap();
        assert_eq!(blocks.len() as u64, coverage["expected"].as_u64().unwrap());
        assert_eq!(blocks.len(), 3);
        assert!(blocks.iter().all(|b| b["sha"] == sha.as_str() && b["files"][0] == 0));
        let data = std::process::Command::new("git")
            .args([
                "diff",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--submodule=short",
                "--find-renames",
                &base,
                &sha,
                "--",
            ])
            .current_dir(&*dir)
            .output()
            .unwrap()
            .stdout;
        assert_eq!(coverage["bytes"], json!(data.len()));
        let recomputed: Vec<Value> = split_diff(&sha, &data).iter().map(Block::to_json).collect();
        assert_eq!(blocks, &recomputed);
        let Collected { coverage: off, .. } = collect(&dir, &base, &sha, vec![], false).await;
        assert_eq!(off["blocks"], json!([]));
        assert_eq!(off["expected"], coverage["expected"]);
    }

    #[tokio::test]
    async fn rename_binary_and_huge_diffs_stay_unreviewable() {
        // AF11–15 of acceptance.test.ts, the coverage half.
        let dir = repo("coverage-inventory");
        std::fs::write(dir.join("a file"), "renamed").unwrap();
        let base = commit(&dir);
        std::fs::rename(dir.join("a file"), dir.join("renamed")).unwrap();
        std::fs::write(dir.join("image"), [0u8, 1, 2]).unwrap();
        let sha = commit(&dir);
        let Collected { coverage, truncated, .. } = collect(&dir, &base, &sha, vec![], true).await;
        let files = coverage["files"].as_array().unwrap();
        assert_eq!(files.iter().find(|f| f["from"] == "a file").map(|f| f["name"].clone()), Some(json!("renamed")));
        assert_eq!(files.iter().find(|f| f["binary"] == true).map(|f| f["bytes"].clone()), Some(json!(3)));
        assert!(truncated);
        std::fs::write(dir.join("big"), vec![b'A'; 5 * 1024 * 1024]).unwrap();
        let next = commit(&dir);
        let Collected { coverage: large, truncated, silent, .. } = collect(&dir, &base, &next, vec![], true).await;
        assert!(truncated);
        let big = large["files"].as_array().unwrap().iter().find(|f| f["name"] == "big").cloned().unwrap();
        assert_eq!(big["bytes"], json!(5 * 1024 * 1024));
        // Over the 4 MiB output limit the diff is not read: no size, no blocks.
        assert_eq!((large.get("bytes"), large["expected"].clone(), large["blocks"].clone()), (None, json!(0), json!([])));
        assert_eq!(large["inventoryComplete"], true);
        assert_eq!(silent, None, "git answered; the difference is too large");
    }

    #[tokio::test]
    async fn a_failing_git_leaves_no_size_and_no_inventory() {
        let dir = repo("coverage-fail");
        std::fs::write(dir.join("x"), "1").unwrap();
        let base = commit(&dir);
        let Collected { coverage, text, truncated, silent } = collect(&dir, &base, &"0".repeat(40), vec![], true).await;
        assert!(truncated && text.is_empty());
        let told = silent.expect("git refused").told();
        assert!(told.starts_with("git 报告了错误（"), "{told}");
        assert_eq!(coverage["files"], json!([]));
        assert_eq!((coverage.get("bytes"), coverage["expected"].clone()), (None, json!(0)));
        assert_eq!(coverage["inventoryComplete"], false);
    }

    #[tokio::test]
    async fn a_small_text_diff_is_read_whole() {
        let dir = repo("coverage-text");
        std::fs::write(dir.join("x.ts"), "export const x = 1;\n").unwrap();
        let base = commit(&dir);
        std::fs::write(dir.join("x.ts"), "export const x = 2;\n").unwrap();
        let sha = commit(&dir);
        let Collected { coverage, text, truncated, .. } = collect(&dir, &base, &sha, vec![], true).await;
        assert!(!truncated);
        assert!(text.starts_with("diff --git a/x.ts b/x.ts\n"));
        assert_eq!(coverage["bytes"], json!(text.len()));
        assert_eq!(
            (coverage["readable"].clone(), coverage["blocks"].clone(), coverage["expected"].clone()),
            (json!(true), json!([]), json!(1))
        );
    }
}
