//! `repairReasons` of repair.ts: when the reviewer asks for rework after a failed check, a failure
//! that points at exactly one delivered file is handed back to that file's task.
//!
//! A check log is untrusted: only a recognised failure class, a numeric location and the relative
//! name of a file from one actual delivery are carried; no log text is copied.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::delivery::Reason;
use super::review::Check;

static MISSING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?-u:\b)(?:TS2307|TS2688|TS7016|MODULE_NOT_FOUND|ERR_MODULE_NOT_FOUND)(?-u:\b)|Cannot find (?:module|package)|command not found")
        .expect("valid pattern")
});
static KIND: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u:\b)(AssertionError|TypeError|SyntaxError|RangeError|ReferenceError|ERR_ASSERTION|TS[0-9]{4,5})(?-u:\b)")
        .expect("valid pattern")
});
static SAFE_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_./-]{1,240}$").expect("valid pattern"));

fn checkout_prefix(cwd: &str, windows: bool, resolve: impl Fn(&str) -> Option<String>) -> String {
    let mut spellings = vec![cwd.to_string()];
    if let Some(resolved) = resolve(cwd)
        && !spellings.contains(&resolved)
    {
        spellings.push(resolved);
    }
    let sep = if windows { r"[\\/]" } else { "/" };
    let patterns: Vec<String> = spellings
        .iter()
        .map(|path| {
            let mut parts: Vec<String> =
                if windows { path.split(['\\', '/']).map(regex::escape).collect() } else { path.split('/').map(regex::escape).collect() };
            if windows && let Some(first) = parts.first_mut() {
                let bytes = first.as_bytes();
                if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
                    let letter = bytes[0] as char;
                    *first = format!("[{}{}]:", letter.to_ascii_lowercase(), letter.to_ascii_uppercase());
                }
            }
            parts.join(sep)
        })
        .collect();
    format!("(?:{}){sep}", patterns.join("|"))
}

/// The reasons that send a failed check back to its one task, or none when the failure cannot be
/// attributed with certainty.
pub fn reasons(checks: &[Check], sha: &str, attempts: &[Value], tasks: &[Value], cwd: &str) -> Vec<Reason> {
    reasons_on(checks, sha, attempts, tasks, cwd, cfg!(windows), |p| {
        super::git_run::realpath(std::path::Path::new(p)).ok().map(|p| p.to_string_lossy().into_owned())
    })
}

fn reasons_on(
    checks: &[Check],
    sha: &str,
    attempts: &[Value],
    tasks: &[Value],
    cwd: &str,
    windows: bool,
    resolve: impl Fn(&str) -> Option<String>,
) -> Vec<Reason> {
    if checks.iter().any(|c| c.sha != sha || c.environment_missing || c.exit_code.is_none() || c.truncated) {
        return Vec::new();
    }
    // The latest accepted delivery of each task, in the order the tasks first delivered.
    let mut latest: Vec<(String, &Value)> = Vec::new();
    for a in attempts.iter().filter(|a| a["invalidated"] != true && truthy(&a["after"]) && a["receipt"] == "PASSED") {
        let id = a["taskId"].as_str().unwrap_or_default().to_string();
        match latest.iter_mut().find(|(t, _)| *t == id) {
            Some(slot) => slot.1 = a,
            None => latest.push((id, a)),
        }
    }
    let prefix = checkout_prefix(cwd, windows, resolve);
    let file_sep = if windows { r"[\\/]" } else { "/" };
    let mut out = Vec::new();
    for check in checks.iter().filter(|c| c.exit_code != Some(0)) {
        let log = check.output.as_str();
        if MISSING.is_match(log) {
            return Vec::new();
        }
        let Some(kind) = KIND.captures(log).map(|c| c[1].to_string()) else { return Vec::new() };
        if !["test", "typecheck", "build"].contains(&check.name.as_str()) {
            return Vec::new();
        }
        let mut hits: Vec<(String, String)> = Vec::new();
        for (id, a) in &latest {
            for file in a["files"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                if !SAFE_FILE.is_match(file) {
                    continue;
                }
                let escaped = file.split('/').map(|part| part.replace('.', r"\.")).collect::<Vec<_>>().join(file_sep);
                let pattern = format!(r"(?m)(?:^|[\s(])(?:{prefix})?{escaped}(?::|\()([0-9]{{1,7}})(?:[:,]([0-9]{{1,6}}))?");
                let Ok(re) = Regex::new(&pattern) else { continue };
                if let Some(found) = re.captures(log) {
                    let location = match found.get(2) {
                        Some(col) => format!("{file}:{}:{}", &found[1], col.as_str()),
                        None => format!("{file}:{}", &found[1]),
                    };
                    match hits.iter_mut().find(|(t, _)| t == id) {
                        Some(slot) => slot.1 = location,
                        None => hits.push((id.clone(), location)),
                    }
                }
            }
        }
        if hits.len() != 1 {
            return Vec::new();
        }
        let (id, location) = hits.remove(0);
        let Some(task) = tasks.iter().find(|t| t["id"] == id.as_str()) else { return Vec::new() };
        if task["role"] == "verify" || task["role"] == "design" || task["writeScope"].as_array().is_none_or(Vec::is_empty) {
            return Vec::new();
        }
        let count = task["acceptanceCriteria"].as_array().map(Vec::len).filter(|n| *n > 0).unwrap_or(1);
        let code = check.exit_code.unwrap_or_default();
        out.push(Reason {
            message: format!("{} 退出码 {code}；{kind}，位置 {location}。只修正相关错误，重新提交后重新执行全部已授权检查。", check.name),
            tasks: vec![id.clone()],
            criteria: (1..=count).map(|i| format!("{id}:{i}")).collect(),
            evidence: vec!["diff".into(), format!("check:{}", check.name)],
        });
    }
    out
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn check(name: &str, code: i64, output: &str) -> Check {
        Check {
            name: name.into(),
            sha: "abc".into(),
            exit_code: Some(code),
            output: output.into(),
            truncated: false,
            environment_missing: false,
            observed_exit_code: Some(code),
            no_answer: None,
            git: None,
        }
    }

    fn fixture() -> (Vec<Value>, Vec<Value>) {
        let attempts = vec![
            json!({"taskId": "core", "after": "s1", "receipt": "PASSED", "files": ["src/core.ts"]}),
            json!({"taskId": "docs", "after": "s2", "receipt": "PASSED", "files": ["docs/core.md"]}),
        ];
        let tasks = vec![
            json!({"id": "core", "role": "implement", "writeScope": ["src/core.ts"], "acceptanceCriteria": ["a", "b"]}),
            json!({"id": "docs", "role": "docs", "writeScope": ["docs/core.md"]}),
        ];
        (attempts, tasks)
    }

    #[test]
    fn a_failure_in_one_delivered_file_goes_back_to_its_task() {
        let (attempts, tasks) = fixture();
        let log = "FAIL\n/work/cand/src/core.ts:12:5 - error TS2322: Type 'string' is not assignable";
        let got = reasons(&[check("typecheck", 2, log)], "abc", &attempts, &tasks, "/work/cand");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].message, "typecheck 退出码 2；TS2322，位置 src/core.ts:12:5。只修正相关错误，重新提交后重新执行全部已授权检查。");
        assert_eq!(got[0].tasks, ["core"]);
        assert_eq!(got[0].criteria, ["core:1", "core:2"]);
        assert_eq!(got[0].evidence, ["diff", "check:typecheck"]);
        let at = reasons(&[check("test", 1, "AssertionError at (src/core.ts(3)")], "abc", &attempts, &tasks, "/x");
        assert_eq!(at[0].message, "test 退出码 1；AssertionError，位置 src/core.ts:3。只修正相关错误，重新提交后重新执行全部已授权检查。");
    }

    #[test]
    fn anything_uncertain_is_not_attributed() {
        let (attempts, tasks) = fixture();
        let both = "TypeError\nsrc/core.ts:1:1\ndocs/core.md:2:1";
        assert!(reasons(&[check("test", 1, both)], "abc", &attempts, &tasks, "/x").is_empty());
        assert!(
            reasons(&[check("test", 1, "TypeError\nCannot find module 'x'\nsrc/core.ts:1")], "abc", &attempts, &tasks, "/x").is_empty()
        );
        assert!(reasons(&[check("lint", 1, "TypeError src/core.ts:1")], "abc", &attempts, &tasks, "/x").is_empty());
        assert!(reasons(&[check("test", 1, "failed src/core.ts:1")], "abc", &attempts, &tasks, "/x").is_empty());
        assert!(reasons(&[check("test", 1, "TypeError src/core.ts:1")], "other", &attempts, &tasks, "/x").is_empty());
        assert!(reasons(&[check("test", 1, "TypeError docs/core.md:1")], "abc", &attempts, &tasks, "/x").len() == 1);
        let mut verify = tasks.clone();
        verify[0]["role"] = json!("verify");
        assert!(reasons(&[check("test", 1, "TypeError src/core.ts:1")], "abc", &attempts, &verify, "/x").is_empty());
        let mut truncated = check("test", 1, "TypeError src/core.ts:1");
        truncated.truncated = true;
        assert!(reasons(&[truncated], "abc", &attempts, &tasks, "/x").is_empty());
    }

    // TS: managed-run.test.ts — 自愈定位：Windows 堆栈中的检出目录可写作短名或长名、任一分隔符和盘符大小写，其他目录不算
    #[test]
    fn checkout_prefix_matches_windows_short_and_long_names_separators_and_drive_case() {
        let prefix = Regex::new(&format!(
            "^{}",
            checkout_prefix(r"C:\Users\RUNNER~1\Temp\co", true, |_| Some(r"C:\Users\runneradmin\Temp\co".into()))
        ))
        .unwrap();
        for seen in [r"C:\Users\runneradmin\Temp\co\", r"c:\Users\RUNNER~1\Temp\co\", "C:/Users/runneradmin/Temp/co/"] {
            assert!(prefix.is_match(seen), "should match {seen}");
        }
        for other in [r"C:\Users\runneradmin\Temp\co2\", r"D:\Users\runneradmin\Temp\co\", r"C:\Users\runneradmin\Temp\co.txt"] {
            assert!(!prefix.is_match(other), "should not match {other}");
        }
        let linux_prefix = Regex::new(&format!("^{}", checkout_prefix("/work/tree", false, |p| Some(p.to_string())))).unwrap();
        assert!(linux_prefix.is_match("/work/tree/"));
        assert!(!linux_prefix.is_match(r"C:\work\tree\"));
    }

    // TS: managed-run.test.ts — 自愈边界：不得把类型检查缺依赖当成可重写的实现问题
    #[test]
    fn missing_dependency_in_typecheck_is_not_attributed() {
        let attempts = vec![json!({"taskId": "api", "receipt": "PASSED", "after": "abc", "files": ["api.ts"]})];
        let tasks = vec![json!({"id": "api", "role": "implement", "writeScope": ["api.ts"]})];
        let got =
            reasons(&[check("typecheck", 2, "api.ts(1,8): error TS2307: Cannot find module 'library'")], "abc", &attempts, &tasks, "/work");
        assert!(got.is_empty());
    }

    // TS: managed-run.test.ts — 自愈诊断：真实测试失败定位到唯一交付文件；重验新提交，不召回无关任务
    #[test]
    fn single_delivered_file_failure_is_attributed_on_posix_and_windows_stacks() {
        let attempts = vec![
            json!({"taskId": "api", "after": "s1", "receipt": "PASSED", "files": ["api.cjs"]}),
            json!({"taskId": "docs", "after": "s2", "receipt": "PASSED", "files": ["docs.txt"]}),
        ];
        let tasks = vec![
            json!({"id": "api", "role": "implement", "writeScope": ["api.cjs"]}),
            json!({"id": "docs", "role": "docs", "writeScope": ["docs.txt"]}),
        ];
        let cases: [(&str, bool, &str, Option<&str>, &str); 3] = [
            ("posix", false, "/work/co", Some("/work/co"), "TypeError: PRIVATE_OUTPUT\n    at module.exports (/work/co/api.cjs:2:9)"),
            (
                "windows-long",
                true,
                r"C:\Users\RUNNER~1\Temp\co",
                Some(r"C:\Users\runneradmin\Temp\co"),
                "TypeError: PRIVATE_OUTPUT\n    at module.exports (C:\\Users\\runneradmin\\Temp\\co\\api.cjs:2:9)",
            ),
            (
                "windows-short-mixed",
                true,
                r"C:\Users\RUNNER~1\Temp\co",
                Some(r"C:\Users\runneradmin\Temp\co"),
                "TypeError: PRIVATE_OUTPUT\n    at module.exports (c:\\Users\\RUNNER~1\\Temp\\co/api.cjs:2:9)",
            ),
        ];
        for (label, windows, cwd, resolved, log) in cases {
            let got = reasons_on(&[check("test", 1, log)], "abc", &attempts, &tasks, cwd, windows, |_| resolved.map(str::to_string));
            assert_eq!(got.len(), 1, "{label}");
            assert_eq!(got[0].tasks, ["api"], "{label}");
            assert!(got[0].message.contains("api.cjs:2:9"), "{label}: {}", got[0].message);
            assert!(got[0].message.contains("TypeError"), "{label}: {}", got[0].message);
            assert!(got[0].message.starts_with("test 退出码 1"), "{label}: {}", got[0].message);
            for forbidden in ["PRIVATE_OUTPUT", "Users", "/work", "Temp"] {
                assert!(!got[0].message.contains(forbidden), "{label}: leaked {forbidden} in {}", got[0].message);
            }
        }
    }

    // PF1: macOS 形态 — 检出目录在 /var/folders，堆栈打印 realpath /private/var/folders
    #[test]
    fn macos_realpath_var_folders_stack_is_attributed() {
        let attempts = vec![json!({"taskId": "api", "after": "s1", "receipt": "PASSED", "files": ["api.cjs"]})];
        let tasks = vec![json!({"id": "api", "role": "implement", "writeScope": ["api.cjs"]})];
        let log = "TypeError: boom\n    at module.exports (/private/var/folders/xy/T/co/api.cjs:2:9)";
        let got = reasons_on(&[check("test", 1, log)], "abc", &attempts, &tasks, "/var/folders/xy/T/co", false, |_| {
            Some("/private/var/folders/xy/T/co".into())
        });
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].tasks, ["api"]);
        assert!(got[0].message.contains("api.cjs:2:9"));
    }

    // PF1: 反例 — 其他检出目录同名文件、非目录边界前缀、正则元字符、非 Windows 反斜杠均不得误归因
    #[test]
    fn counterexamples_are_not_attributed() {
        let attempts = vec![
            json!({"taskId": "api", "after": "s1", "receipt": "PASSED", "files": ["api.cjs"]}),
            json!({"taskId": "core", "after": "s2", "receipt": "PASSED", "files": ["src/core.ts"]}),
        ];
        let tasks = vec![
            json!({"id": "api", "role": "implement", "writeScope": ["api.cjs"]}),
            json!({"id": "core", "role": "implement", "writeScope": ["src/core.ts"]}),
        ];
        // Other checkout directories with the same file name.
        for log in [
            "TypeError\n    at f (C:\\w\\co2\\api.cjs:2:9)",
            "TypeError\n    at f (D:\\w\\co\\api.cjs:2:9)",
            "TypeError\n    at f (C:\\other\\api.cjs:2:9)",
        ] {
            let got = reasons_on(&[check("test", 1, log)], "abc", &attempts, &tasks, r"C:\w\co", true, |p| Some(p.to_string()));
            assert!(got.is_empty(), "should not attribute: {log}");
        }
        for log in ["TypeError\n    at f (/work/co2/api.cjs:2:9)", "TypeError\n    at f (/elsewhere/api.cjs:2:9)"] {
            let got = reasons_on(&[check("test", 1, log)], "abc", &attempts, &tasks, "/work/co", false, |p| Some(p.to_string()));
            assert!(got.is_empty(), "should not attribute: {log}");
        }
        // Prefix not on a directory boundary.
        let got = reasons_on(&[check("test", 1, "TypeError\n/work/coapi.cjs:2:9")], "abc", &attempts, &tasks, "/work/co", false, |p| {
            Some(p.to_string())
        });
        assert!(got.is_empty());
        let got = reasons_on(&[check("test", 1, "TypeError\nC:\\w\\coapi.cjs:2:9")], "abc", &attempts, &tasks, r"C:\w\co", true, |p| {
            Some(p.to_string())
        });
        assert!(got.is_empty());
        // Regex metacharacters in file name and cwd.
        let got = reasons_on(&[check("test", 1, "TypeError\nsrc/coreXts:1:1")], "abc", &attempts, &tasks, "/work", false, |p| {
            Some(p.to_string())
        });
        assert!(got.is_empty());
        let got = reasons_on(
            &[check("test", 1, "TypeError\n/work/aab (1)/src/core.ts:1:1")],
            "abc",
            &attempts,
            &tasks,
            "/work/a+b (1)",
            false,
            |p| Some(p.to_string()),
        );
        assert!(got.is_empty());
        let got = reasons_on(
            &[check("test", 1, "TypeError\n/work/a+b (1)/src/core.ts:1:1")],
            "abc",
            &attempts,
            &tasks,
            "/work/a+b (1)",
            false,
            |p| Some(p.to_string()),
        );
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].tasks, ["core"]);
        // Backslash path on non-Windows mode must not match.
        let got =
            reasons_on(&[check("test", 1, "TypeError\nC:\\work\\tree\\api.cjs:2:9")], "abc", &attempts, &tasks, "/work/tree", false, |p| {
                Some(p.to_string())
            });
        assert!(got.is_empty());
    }

    // PF1: 反例 — 非 Windows 模式下检出目录与文件名之间的反斜杠不算分隔符
    #[test]
    fn non_windows_mode_does_not_treat_backslash_as_separator() {
        let attempts = vec![
            json!({"taskId": "api", "after": "s1", "receipt": "PASSED", "files": ["api.cjs"]}),
            json!({"taskId": "core", "after": "s2", "receipt": "PASSED", "files": ["src/core.ts"]}),
        ];
        let tasks = vec![
            json!({"id": "api", "role": "implement", "writeScope": ["api.cjs"]}),
            json!({"id": "core", "role": "implement", "writeScope": ["src/core.ts"]}),
        ];
        for log in [
            "TypeError\n    at f (/work\\tree\\api.cjs:2:9)",
            "TypeError\n    at f (/work\\tree/api.cjs:2:9)",
            "TypeError\n    at f (/work/tree/src\\core.ts:1:1)",
            "TypeError\n    at f (src\\core.ts:1:1)",
        ] {
            let got = reasons_on(&[check("test", 1, log)], "abc", &attempts, &tasks, "/work/tree", false, |p| Some(p.to_string()));
            assert!(got.is_empty(), "non-Windows mode must not attribute backslash path: {log}");
        }
        // Positive control: the same inputs with windows=true and Windows paths attribute to `core`.
        let control = reasons_on(
            &[check("test", 1, "TypeError\n    at f (C:\\work\\tree\\src\\core.ts:1:1)")],
            "abc",
            &attempts,
            &tasks,
            r"C:\work\tree",
            true,
            |p| Some(p.to_string()),
        );
        assert_eq!(control.len(), 1);
        assert_eq!(control[0].tasks, ["core"]);
    }
}
