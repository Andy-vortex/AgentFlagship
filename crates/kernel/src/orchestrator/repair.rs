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

/// The reasons that send a failed check back to its one task, or none when the failure cannot be
/// attributed with certainty.
pub fn reasons(checks: &[Check], sha: &str, attempts: &[Value], tasks: &[Value], cwd: &str) -> Vec<Reason> {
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
    let prefix = regex::escape(cwd);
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
                let pattern =
                    format!(r"(?m)(?:^|[\s(])(?:{prefix}/)?{}(?::|\()([0-9]{{1,7}})(?:[:,]([0-9]{{1,6}}))?", file.replace('.', r"\."));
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
}
