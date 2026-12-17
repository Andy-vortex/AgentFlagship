//! The environment a child program gets (packages/kernel/src/pty/worker-env.ts, the fork's fix
//! "keep kernel launch and control variables out of worker environments").
//!
//! The kernel's own launch and control variables are removed; everything the user exported in
//! their shell (API keys, proxies, PATH, locale, HOME, each CLI's own settings) is passed on,
//! because the CLIs need it. The session token and the key that seals stored provider keys are
//! never in the kernel's environment (they live in memory and in `secret.key`), so no child can
//! inherit them. Then the call's explicit patch is applied: `Some` sets, `None` removes.

use std::ffi::{OsStr, OsString};

/// `KERNEL_ONLY_KEYS` of worker-env.ts, same list.
pub const KERNEL_ONLY_KEYS: &[&str] = &[
    // Kernel listener and UI folder; a dev server in the workspace that reads PORT would fight
    // the kernel for its port.
    "HOST",
    "PORT",
    "AGENT_OFFICE_HOST",
    "AGENT_OFFICE_WORKSPACE",
    "AGENT_OFFICE_UI_DIST",
    // Kernel switches.
    "AF_UNIT_PRICES",
    "AF_SHADOW_DIFF",
    // Set when Electron's Node runs the kernel; inherited, it turns Electron apps a worker starts
    // into plain Node.
    "ELECTRON_RUN_AS_NODE",
    // Node parent/child IPC channel.
    "NODE_CHANNEL_FD",
    "NODE_CHANNEL_SERIALIZATION_MODE",
    "NODE_UNIQUE_ID",
];

/// One change to the inherited environment.
pub type EnvPatch = Vec<(String, Option<String>)>;

fn is_kernel_only(key: &OsStr, windows: bool) -> bool {
    let Some(key) = key.to_str() else { return false };
    if windows {
        // Windows variable names are case-insensitive.
        let upper = key.to_ascii_uppercase();
        KERNEL_ONLY_KEYS.contains(&upper.as_str())
    } else {
        KERNEL_ONLY_KEYS.contains(&key)
    }
}

fn same_key(a: &OsStr, b: &OsStr, windows: bool) -> bool {
    if windows {
        match (a.to_str(), b.to_str()) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            _ => a == b,
        }
    } else {
        a == b
    }
}

/// `workerEnv(base, patch)`: `base` filtered, then `patch` applied.
pub fn worker_env<I>(base: I, patch: &EnvPatch, windows: bool) -> Vec<(OsString, OsString)>
where
    I: IntoIterator<Item = (OsString, OsString)>,
{
    let mut env: Vec<(OsString, OsString)> = base.into_iter().filter(|(key, _)| !is_kernel_only(key, windows)).collect();
    for (key, value) in patch {
        let key = OsString::from(key);
        env.retain(|(k, _)| !same_key(k, &key, windows));
        if let Some(value) = value {
            env.push((key, OsString::from(value)));
        }
    }
    env
}

/// The kernel's environment filtered for a child on this system.
pub fn from_kernel(patch: &EnvPatch) -> Vec<(OsString, OsString)> {
    worker_env(std::env::vars_os(), patch, cfg!(windows))
}

/// Looks a variable up in a built environment (case-insensitive on Windows).
pub fn lookup<'a>(env: &'a [(OsString, OsString)], key: &str, windows: bool) -> Option<&'a OsStr> {
    env.iter().rev().find(|(k, _)| same_key(k, OsStr::new(key), windows)).map(|(_, v)| v.as_os_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(items: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        items.iter().map(|(k, v)| (OsString::from(k), OsString::from(v))).collect()
    }

    fn sorted(mut env: Vec<(OsString, OsString)>) -> Vec<(String, String)> {
        env.sort();
        env.into_iter().map(|(k, v)| (k.into_string().unwrap(), v.into_string().unwrap())).collect()
    }

    /// Same input and expected result as worker-env.test.ts "执行成员环境去掉内核专用变量…".
    #[test]
    fn kernel_variables_are_removed_and_the_users_are_kept() {
        let base = pairs(&[
            ("PATH", "/usr/bin"),
            ("HOME", "/home/u"),
            ("LANG", "zh_CN.UTF-8"),
            ("HTTPS_PROXY", "http://proxy:8080"),
            ("ANTHROPIC_API_KEY", "user-key"),
            ("OPENAI_BASE_URL", "https://example.test"),
            ("XDG_CONFIG_HOME", "/home/u/.config"),
            ("NODE_OPTIONS", "--max-old-space-size=4096"),
            ("CODEX_HOME", "/home/u/.codex"),
            ("HOST", "127.0.0.1"),
            ("PORT", "3001"),
            ("AGENT_OFFICE_WORKSPACE", "/w"),
            ("AGENT_OFFICE_UI_DIST", "/ui"),
            ("AGENT_OFFICE_HOST", "0.0.0.0"),
            ("ELECTRON_RUN_AS_NODE", "1"),
            ("NODE_CHANNEL_FD", "3"),
            ("NODE_CHANNEL_SERIALIZATION_MODE", "json"),
            ("AF_UNIT_PRICES", "{}"),
            ("AF_SHADOW_DIFF", "1"),
        ]);
        let patch: EnvPatch =
            vec![("AGENT_OFFICE_ROLE".into(), Some("worker".into())), ("LANG".into(), Some("C".into())), ("HOME".into(), None)];
        let expected = sorted(pairs(&[
            ("PATH", "/usr/bin"),
            ("LANG", "C"),
            ("HTTPS_PROXY", "http://proxy:8080"),
            ("ANTHROPIC_API_KEY", "user-key"),
            ("OPENAI_BASE_URL", "https://example.test"),
            ("XDG_CONFIG_HOME", "/home/u/.config"),
            ("NODE_OPTIONS", "--max-old-space-size=4096"),
            ("CODEX_HOME", "/home/u/.codex"),
            ("AGENT_OFFICE_ROLE", "worker"),
        ]));
        assert_eq!(sorted(worker_env(base.clone(), &patch, false)), expected);
        assert_eq!(sorted(worker_env(base, &patch, true)), expected);
    }

    #[test]
    fn windows_names_are_case_insensitive() {
        let base = pairs(&[("Port", "3001"), ("electron_run_as_node", "1"), ("Path", "C:\\bin")]);
        let env = worker_env(base.clone(), &vec![("PATH".into(), Some("D:\\bin".into()))], true);
        assert_eq!(sorted(env), vec![("PATH".to_string(), "D:\\bin".to_string())]);
        // POSIX names are case-sensitive: only the exact kernel names are removed.
        let env = worker_env(base, &vec![], false);
        assert_eq!(env.len(), 3);
        assert_eq!(lookup(&pairs(&[("Path", "x")]), "PATH", true), Some(OsStr::new("x")));
        assert_eq!(lookup(&pairs(&[("Path", "x")]), "PATH", false), None);
    }
}
