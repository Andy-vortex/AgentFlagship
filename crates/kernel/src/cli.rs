//! AI CLI discovery (process.md "CLIs the kernel scans and runs"): find each built-in binary on
//! PATH and the usual install folders, probe `<binary> --version` with a 3 s limit through the
//! child process layer (so Windows npm shims run as `node <script>`), and build the CLI store and
//! agent list. No other tool's config file is opened here (consent rules). Installs: install.rs.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value, json};

/// Output kept from a `--version`, `where` or `which` probe.
const PROBE_OUTPUT_BYTES: usize = 64 * 1024;

pub struct CliDef {
    pub id: &'static str,
    pub name: &'static str,
    pub display_name: &'static str,
    pub package_name: &'static str,
    pub install_command: &'static str,
    pub binary_name: &'static str,
    pub aliases: &'static [&'static str],
    pub description: &'static str,
    pub role_tag: &'static str,
}

const fn by_os(windows: &'static str, mac: &'static str, other: &'static str) -> &'static str {
    if cfg!(windows) {
        windows
    } else if cfg!(target_os = "macos") {
        mac
    } else {
        other
    }
}

/// `BUILTIN_CLI_LIST` of packages/kernel/src/scanner/cli-scanner.ts, same order and texts.
pub const BUILTIN_CLIS: &[CliDef] = &[
    CliDef {
        id: "claude",
        name: "claude",
        display_name: "Claude Code",
        package_name: "@anthropic-ai/claude-code",
        install_command: "npm install -g @anthropic-ai/claude-code",
        binary_name: "claude",
        aliases: &[],
        description: "Anthropic 官方终端智能体，擅长架构规划、长上下文重构与多文件协同",
        role_tag: "全栈架构师",
    },
    CliDef {
        id: "codex",
        name: "codex",
        display_name: "Codex CLI",
        package_name: "@openai/codex",
        install_command: "npm install -g @openai/codex",
        binary_name: "codex",
        aliases: &[],
        description: "OpenAI 官方终端编码助手，擅长快速代码实现、单元测试与问题排查",
        role_tag: "核心编码工程师",
    },
    CliDef {
        id: "opencode",
        name: "opencode",
        display_name: "OpenCode",
        package_name: "opencode-ai",
        install_command: "npm install -g opencode-ai",
        binary_name: "opencode",
        aliases: &[],
        description: "开源多模型终端编码 CLI，支持灵活切换底层大模型供应商",
        role_tag: "系统重构专家",
    },
    CliDef {
        id: "aider",
        name: "aider",
        display_name: "Aider",
        package_name: "aider-chat",
        install_command: "pip install -U aider-chat",
        binary_name: "aider",
        aliases: &[],
        description: "Git 深度集成结对编程 CLI，自动生成整洁提交与代码补丁",
        role_tag: "结对编程助手",
    },
    CliDef {
        id: "antigravity",
        name: "agy",
        display_name: "Antigravity CLI",
        package_name: "antigravity-cli",
        install_command: by_os(
            "powershell -NoProfile -Command \"irm https://antigravity.google/cli/install.ps1 | iex\"",
            "curl -fsSL https://antigravity.google/cli/install.sh | bash",
            "curl -fsSL https://antigravity.google/cli/install.sh | bash",
        ),
        binary_name: "agy",
        aliases: &[],
        description: "Google Antigravity 官方终端智能体（agy），支持深度推理、多工具协同与流式输出",
        role_tag: "全栈智能体",
    },
    CliDef {
        id: "grok",
        name: "grok",
        display_name: "Grok CLI",
        package_name: "@xai-official/grok",
        install_command: "npm install -g @xai-official/grok",
        binary_name: "grok",
        aliases: &[],
        description: "xAI 官方 Grok 终端编码助手，擅长高速推理、实时代码生成与问题排查",
        role_tag: "高速推理工程师",
    },
    CliDef {
        id: "cursor",
        name: "cursor",
        display_name: "Cursor CLI",
        package_name: "cursor-cli",
        install_command: by_os(
            "powershell -NoProfile -Command \"irm 'https://cursor.com/install?win32=true' | iex\"",
            "curl https://cursor.com/install -fsS | bash",
            "curl https://cursor.com/install -fsS | bash",
        ),
        binary_name: "cursor-agent",
        aliases: &["agent"],
        description: "Cursor 官方终端智能体（cursor-agent / agent），深度契合工程检索与实时流式编辑",
        role_tag: "工程协同主程",
    },
    CliDef {
        id: "codebuddy",
        name: "codebuddy",
        display_name: "CodeBuddy / WorkBuddy",
        package_name: "@tencent-ai/codebuddy-code",
        install_command: "npm install -g @tencent-ai/codebuddy-code",
        binary_name: "codebuddy",
        aliases: &["cbc"],
        description: "腾讯 CodeBuddy / WorkBuddy 官方终端编码引擎，支持中文工程规范与混元/DeepSeek 多模型",
        role_tag: "全栈协作工程师",
    },
    CliDef {
        id: "gemini",
        name: "gemini",
        display_name: "Gemini CLI",
        package_name: "@google/gemini-cli",
        install_command: "npm install -g @google/gemini-cli",
        binary_name: "gemini",
        aliases: &[],
        description: "Google 开源终端编码 Agent，支持 1M 超长上下文仓库理解与 stream-json 输出",
        role_tag: "长上下文分析专家",
    },
    CliDef {
        id: "qwen",
        name: "qwen",
        display_name: "Qwen Code",
        package_name: "@qwen-code/qwen-code",
        install_command: "npm install -g @qwen-code/qwen-code",
        binary_name: "qwen",
        aliases: &[],
        description: "阿里通义开源终端编码 Agent，兼容通义千问及 DeepSeek 等多模型路由",
        role_tag: "多模型全栈工程师",
    },
    CliDef {
        id: "kimi",
        name: "kimi",
        display_name: "Kimi Code CLI",
        package_name: "@moonshot-ai/kimi-code",
        install_command: "npm install -g @moonshot-ai/kimi-code",
        binary_name: "kimi",
        aliases: &[],
        description: "月之暗面 Kimi 官方终端编程智能体，擅长超长项目上下文分析与 Git 协同",
        role_tag: "深度上下文工程师",
    },
    CliDef {
        id: "copilot",
        name: "copilot",
        display_name: "GitHub Copilot CLI",
        package_name: "@github/copilot",
        install_command: "npm install -g @github/copilot",
        binary_name: "copilot",
        aliases: &[],
        description: "GitHub 官方独立终端编程 Agent，直接复用 GitHub Copilot 订阅与仓库协同流",
        role_tag: "GitHub 协同工程师",
    },
    CliDef {
        id: "goose",
        name: "goose",
        display_name: "Goose",
        package_name: "block-goose-cli",
        install_command: by_os(
            "powershell -NoProfile -Command \"irm https://github.com/aaif-goose/goose/releases/download/stable/download_cli.ps1 | iex\"",
            "curl -fsSL https://github.com/aaif-goose/goose/releases/download/stable/download_cli.sh | bash",
            "curl -fsSL https://github.com/aaif-goose/goose/releases/download/stable/download_cli.sh | bash",
        ),
        binary_name: "goose",
        aliases: &[],
        description: "Block / Linux Foundation 开源可扩展终端 Agent，支持多模型与 MCP 工具生态",
        role_tag: "开源自动化工程师",
    },
    CliDef {
        id: "amp",
        name: "amp",
        display_name: "Amp",
        package_name: "@ampcode/cli",
        install_command: by_os(
            "npm install -g @ampcode/cli",
            "curl -fsSL https://ampcode.com/install.sh | bash",
            "curl -fsSL https://ampcode.com/install.sh | bash",
        ),
        binary_name: "amp",
        aliases: &[],
        description: "Sourcegraph 官方编码智能体 CLI，擅长深度代码库检索、自主研究与复杂重构",
        role_tag: "深度检索工程师",
    },
    CliDef {
        id: "droid",
        name: "droid",
        display_name: "Factory Droid",
        package_name: "factory-droid-cli",
        install_command: by_os(
            "powershell -NoProfile -Command \"irm https://app.factory.ai/cli/windows | iex\"",
            "curl -fsSL https://app.factory.ai/cli | sh",
            "curl -fsSL https://app.factory.ai/cli | sh",
        ),
        binary_name: "droid",
        aliases: &[],
        description: "Factory AI 自主终端研发智能体，专注从需求拆解到 PR 交付的端到端工程流",
        role_tag: "自主研发工程师",
    },
    CliDef {
        id: "kiro",
        name: "kiro",
        display_name: "Kiro CLI",
        package_name: "kiro-cli",
        install_command: by_os(
            "powershell -NoProfile -Command \"irm 'https://cli.kiro.dev/install.ps1' | iex\"",
            "curl -fsSL https://cli.kiro.dev/install | bash",
            "curl -fsSL https://cli.kiro.dev/install | bash",
        ),
        binary_name: "kiro-cli",
        aliases: &["kiro", "q"],
        description: "AWS Kiro 规范驱动终端智能体，擅长结构化 Spec 设计、任务追踪与多文件生成",
        role_tag: "规范架构工程师",
    },
    CliDef {
        id: "cline",
        name: "cline",
        display_name: "Cline CLI",
        package_name: "cline",
        install_command: "npm install -g cline",
        binary_name: "cline",
        aliases: &[],
        description: "高人气开源自主编码助手 Cline 官方终端版，支持多模型供应商与全自主文件编辑",
        role_tag: "自主编码工程师",
    },
    CliDef {
        id: "kilo",
        name: "kilo",
        display_name: "Kilo Code CLI",
        package_name: "@kilocode/cli",
        install_command: "npm install -g @kilocode/cli",
        binary_name: "kilo",
        aliases: &["kilocode"],
        description: "开源多模型终端编码 Agent，支持架构/编码/调试多模式协同与灵活模型路由",
        role_tag: "多模式开发工程师",
    },
    CliDef {
        id: "vibe",
        name: "vibe",
        display_name: "Mistral Vibe",
        package_name: "mistral-vibe",
        install_command: by_os(
            "uv tool install mistral-vibe",
            "curl -LsSf https://mistral.ai/vibe/install.sh | bash",
            "curl -LsSf https://mistral.ai/vibe/install.sh | bash",
        ),
        binary_name: "vibe",
        aliases: &[],
        description: "Mistral AI 官方开源终端编程 Agent，由 Devstral 驱动，擅长代码库探索与快速迭代",
        role_tag: "敏捷编码工程师",
    },
    CliDef {
        id: "auggie",
        name: "auggie",
        display_name: "Auggie CLI",
        package_name: "@augmentcode/auggie",
        install_command: "npm install -g @augmentcode/auggie",
        binary_name: "auggie",
        aliases: &[],
        description: "Augment Code 官方终端智能体，搭载深层上下文引擎，擅长大型仓库审查与测试修复",
        role_tag: "仓库上下文专家",
    },
    CliDef {
        id: "continue",
        name: "continue",
        display_name: "Continue CLI",
        package_name: "@continuedev/cli",
        install_command: "npm install -g @continuedev/cli",
        binary_name: "cn",
        aliases: &["continue"],
        description: "Continue.dev 开源终端编码 Agent（cn），支持自定义模型规则、headless 流水线与协同",
        role_tag: "开源协同工程师",
    },
    CliDef {
        id: "crush",
        name: "crush",
        display_name: "Crush",
        package_name: "@charmland/crush",
        install_command: "npm install -g @charmland/crush",
        binary_name: "crush",
        aliases: &[],
        description: "Charmbracelet 出品的终端原生 AI 编码智能体，兼具极致 TUI 交互与多模型/LSP 支持",
        role_tag: "终端交互工程师",
    },
    CliDef {
        id: "openhands",
        name: "openhands",
        display_name: "OpenHands CLI",
        package_name: "openhands",
        install_command: "uv tool install openhands",
        binary_name: "openhands",
        aliases: &[],
        description: "原 OpenDevin 开源软件工程智能体 CLI，擅长端到端问题修复、命令执行与沙箱验证",
        role_tag: "软件工程智能体",
    },
    CliDef {
        id: "rovodev",
        name: "rovodev",
        display_name: "Rovo Dev CLI",
        package_name: "acli",
        install_command: by_os(
            "winget install Atlassian.ACLI",
            "brew install atlassian/tap/acli",
            "curl -LO https://acli.atlassian.com/linux/latest/acli_linux_amd64/acli && chmod +x acli && sudo mv acli /usr/local/bin/",
        ),
        binary_name: "acli",
        aliases: &["rovodev"],
        description: "Atlassian 官方终端研发智能体（acli rovodev），深度衔接 Jira/Bitbucket 研发工作流",
        role_tag: "研发效能工程师",
    },
];

/// Default model names shown when a CLI's own config names none (`DEFAULT_CLI_MODELS`), with the
/// environment overrides of process.md. Config files are not read in this stage.
/// `classifyInstallCommand`: only a plain package-manager install may run inside the app.
pub fn manual_install_reason(command: &str) -> Option<&'static str> {
    let trimmed = command.trim();
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    if words.contains(&"sudo") {
        return Some("安装命令需要管理员权限（sudo）");
    }
    let lower = trimmed.to_ascii_lowercase();
    let word_hit = |w: &str| lower.split(|c: char| !c.is_ascii_alphanumeric() && c != '-').any(|part| part == w);
    if ["curl", "wget", "irm", "iwr", "invoke-webrequest", "invoke-restmethod", "iex"].iter().any(|w| word_hit(w))
        || trimmed.contains("://")
    {
        return Some("安装命令会从网络下载脚本或文件并直接执行");
    }
    if trimmed.is_empty() || trimmed.chars().any(|c| "|&;<>()`$\"'\\\n\r".contains(c)) {
        return Some("安装命令需要通过 shell 执行");
    }
    // Audit item 24: winget may raise a UAC prompt or ask to accept source and package
    // agreements, so an unattended install cannot be promised, whatever options it carries.
    if words[0].eq_ignore_ascii_case("winget") || words[0].eq_ignore_ascii_case("winget.exe") {
        return Some("winget 安装可能弹出管理员授权或协议确认，无法无人值守完成");
    }
    // Manager, install verb, and the only options allowed: they pick a global or upgraded
    // install, never where the package comes from.
    let (verbs, flags): (&[&str], &[&str]) = match words[0] {
        "npm" => (&["install"], &["-g", "--global"]),
        "pnpm" => (&["add", "install"], &["-g", "--global"]),
        "pip" | "pip3" => (&["install"], &["-U", "--upgrade"]),
        "brew" => (&["install"], &[]),
        "uv" => (&["tool install"], &[]),
        _ => (&[], &[]),
    };
    let verb = verbs.iter().find(|v| {
        let n = v.split(' ').count();
        words.get(1..1 + n).map(|w| w.join(" ")) == Some(v.to_string())
    });
    let Some(verb) = verb else { return Some("安装命令不是常见包管理器的安装命令") };
    // Audit item 23: every other argument is a plain package name (no option, no git, file or
    // registry source, no local folder, no version range).
    let packages: Vec<&str> = words[1 + verb.split(' ').count()..].iter().copied().filter(|w| !flags.contains(w)).collect();
    if packages.is_empty() {
        return Some("安装命令不是常见包管理器的安装命令");
    }
    if packages.iter().all(|p| is_package_name(p) || words[0] == "brew" && is_tap_formula(p)) {
        None
    } else {
        Some("安装命令带有包名以外的参数（选项、来源地址或本地路径）")
    }
}

/// One name segment: a lower-case letter or digit, then lower-case letters, digits, `.`, `_`, `-`.
fn is_name_segment(segment: &str) -> bool {
    let mut chars = segment.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

/// `name` or `@scope/name`, as npm, PyPI and uv package names are written.
fn is_package_name(arg: &str) -> bool {
    match arg.strip_prefix('@') {
        Some(scoped) => scoped.split_once('/').is_some_and(|(scope, name)| is_name_segment(scope) && is_name_segment(name)),
        None => is_name_segment(arg),
    }
}

/// Homebrew's `owner/tap/formula`.
fn is_tap_formula(arg: &str) -> bool {
    let parts: Vec<&str> = arg.split('/').collect();
    parts.len() == 3 && parts.iter().all(|p| is_name_segment(p))
}

fn candidate_dirs(home: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut add = |dir: PathBuf| {
        if !dir.as_os_str().is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    };
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            add(dir);
        }
    }
    add(PathBuf::from("/opt/homebrew/bin"));
    add(PathBuf::from("/usr/local/bin"));
    for rel in [
        &[".local", "bin"][..],
        &[".npm-global", "bin"],
        &["Library", "pnpm"],
        &[".local", "share", "pnpm"],
        &[".antigravity", "bin"],
        &[".gemini", "antigravity", "bin"],
        &[".gemini", "antigravity-cli", "bin"],
        &[".cursor", "bin"],
        &[".codebuddy", "bin"],
        &[".kimi", "bin"],
        &[".amp", "bin"],
        &[".factory", "bin"],
        &[".kiro", "bin"],
        &[".cargo", "bin"],
    ] {
        add(rel.iter().fold(home.to_path_buf(), |p, part| p.join(part)));
    }
    if let Ok(entries) = std::fs::read_dir(home.join(".nvm").join("versions").join("node")) {
        for entry in entries.flatten() {
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                add(entry.path().join("bin"));
            }
        }
    }
    dirs
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else { return false };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    true
}

/// Runs `program args` through the process layer (no shell, worker environment, own process
/// group, hard time limit) and returns the first line of its output when it exits 0.
async fn first_line_of(program: &str, args: &[&str], limit: Duration) -> Option<String> {
    let spec = crate::process::Spec::new(program, args.iter().copied())
        .time_limit(limit)
        .grace(Duration::from_millis(500))
        .output(crate::process::Output::Capture(PROBE_OUTPUT_BYTES));
    let finished = crate::process::run(spec).await.ok()?;
    if !finished.success() {
        return None;
    }
    let text = if finished.stdout.chars().any(|c| !c.is_whitespace()) { &finished.stdout } else { &finished.stderr };
    text.trim().lines().next().map(|l| l.trim().to_string()).filter(|l| !l.is_empty())
}

fn is_regular_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

/// Parses a Windows `;`-separated `PATH` value into ordered, deduplicated directory paths,
/// stripping surrounding quotes and skipping empty entries.
fn windows_path_dirs(path_env: &str) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for raw in path_env.split(';') {
        let trimmed = raw.trim().trim_matches('"').trim();
        if trimmed.is_empty() {
            continue;
        }
        let dir = PathBuf::from(trimmed);
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// Searches `path_dirs` (never the current working directory) and then `%APPDATA%\npm` for a
/// regular file matching `name` using Windows extension precedence:
/// - Across `path_dirs`: `.exe`, then `.cmd`, then `.ps1`, then no extension.
/// - In `%APPDATA%\npm`: `.cmd`, then `.exe`, then `.ps1`, then no extension.
fn find_binary_windows(name: &str, path_dirs: &[PathBuf], app_data: Option<&Path>) -> Option<PathBuf> {
    let mut existing_dirs: Vec<&Path> = Vec::new();
    for dir in path_dirs {
        if dir.as_os_str().is_empty() || !dir.is_dir() {
            continue;
        }
        if !existing_dirs.contains(&dir.as_path()) {
            existing_dirs.push(dir.as_path());
        }
    }
    for ext in [".exe", ".cmd", ".ps1", ""] {
        let file_name = format!("{name}{ext}");
        for dir in &existing_dirs {
            let candidate = dir.join(&file_name);
            if is_regular_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    if let Some(app_data) = app_data {
        let npm_dir = app_data.join("npm");
        if npm_dir.is_dir() {
            for ext in [".cmd", ".exe", ".ps1", ""] {
                let candidate = npm_dir.join(format!("{name}{ext}"));
                if is_regular_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

async fn find_binary(name: &str, home: &Path) -> Option<PathBuf> {
    if cfg!(windows) {
        let path_dirs = std::env::var_os("PATH").map(|p| windows_path_dirs(&p.to_string_lossy())).unwrap_or_default();
        let app_data = std::env::var_os("APPDATA").map(PathBuf::from);
        return find_binary_windows(name, &path_dirs, app_data.as_deref());
    }
    for dir in candidate_dirs(home) {
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    let found = first_line_of("which", &[name], Duration::from_secs(2)).await?;
    let path = PathBuf::from(found);
    is_executable_file(&path).then_some(path)
}

/// First `x.y.z` (with optional pre-release) in the first output line, else that line cut to 48.
pub fn version_from_line(line: &str) -> String {
    for start in 0..line.len() {
        if !line.is_char_boundary(start) {
            continue;
        }
        let rest = &line[start..];
        let body = rest.strip_prefix('v').unwrap_or(rest);
        let mut parts = 0;
        let mut index = 0;
        let b = body.as_bytes();
        loop {
            let digits = b[index..].iter().take_while(|c| c.is_ascii_digit()).count();
            if digits == 0 {
                break;
            }
            index += digits;
            parts += 1;
            if parts == 3 || b.get(index) != Some(&b'.') {
                break;
            }
            index += 1;
        }
        if parts == 3 {
            let mut end = index;
            if matches!(b.get(end), Some(b'-') | Some(b'+')) {
                let tail = b[end + 1..].iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'_' || **c == b'.').count();
                if tail > 0 {
                    end += 1 + tail;
                }
            }
            let prefix = if rest.starts_with('v') { 1 } else { 0 };
            return rest[..prefix + end].to_string();
        }
    }
    line.chars().take(48).collect()
}

async fn scan_one(def: &'static CliDef, home: PathBuf) -> Value {
    let mut path = None;
    for name in std::iter::once(&def.binary_name).chain(def.aliases.iter()) {
        if let Some(found) = find_binary(name, &home).await {
            path = Some(found);
            break;
        }
    }
    let version = match &path {
        Some(p) => first_line_of(&p.to_string_lossy(), &["--version"], Duration::from_secs(3)).await.map(|l| version_from_line(&l)),
        None => None,
    };
    let mut item = store_item(def);
    item.insert("installed".into(), json!(path.is_some()));
    if let Some(p) = path {
        item.insert("executablePath".into(), json!(p.to_string_lossy()));
    }
    if let Some(v) = version {
        item.insert("version".into(), json!(v));
    }
    item.insert("scannedAt".into(), json!(crate::util::now_ms()));
    item.insert("installing".into(), json!(false));
    Value::Object(item)
}

fn store_item(def: &CliDef) -> Map<String, Value> {
    let mut item = Map::new();
    item.insert("id".into(), json!(def.id));
    item.insert("name".into(), json!(def.name));
    item.insert("displayName".into(), json!(def.display_name));
    item.insert("packageName".into(), json!(def.package_name));
    item.insert("installCommand".into(), json!(def.install_command));
    match manual_install_reason(def.install_command) {
        Some(reason) => {
            item.insert("installMode".into(), json!("manual"));
            item.insert("installNote".into(), json!(reason));
        }
        None => {
            item.insert("installMode".into(), json!("in-app"));
        }
    }
    item.insert("binaryName".into(), json!(def.binary_name));
    item.insert("description".into(), json!(def.description));
    item.insert("installed".into(), json!(false));
    item
}

/// Scans every built-in CLI concurrently and returns the CLI store in list order.
pub async fn scan(home: &Path) -> Vec<Value> {
    let tasks: Vec<_> = BUILTIN_CLIS.iter().map(|def| tokio::spawn(scan_one(def, home.to_path_buf()))).collect();
    let mut items = Vec::with_capacity(tasks.len());
    for (task, def) in tasks.into_iter().zip(BUILTIN_CLIS) {
        items.push(task.await.unwrap_or_else(|_| Value::Object(store_item(def))));
    }
    items
}

/// `buildAgentsList`: one agent per CLI plus one per custom API agent, with the model and usage
/// view of quota.rs.
pub fn build_agents(
    cli_store: &[Value],
    custom_agents: &[Value],
    providers_ready: &dyn Fn(&str) -> (bool, Option<String>),
    supervisor: &str,
    quotas: &crate::quota::Tracker,
) -> Vec<Value> {
    let mut agents = Vec::new();
    for cli in cli_store {
        let id = cli["id"].as_str().unwrap_or_default();
        let def = BUILTIN_CLIS.iter().find(|d| d.id == id);
        let installed = cli["installed"].as_bool().unwrap_or(false);
        let mut agent = Map::new();
        agent.insert("id".into(), json!(id));
        agent.insert("name".into(), cli["name"].clone());
        agent.insert("displayName".into(), cli["displayName"].clone());
        agent.insert("kind".into(), json!("cli"));
        agent.insert("installed".into(), json!(installed));
        for key in ["executablePath", "version"] {
            if let Some(v) = cli.get(key) {
                agent.insert(key.into(), v.clone());
            }
        }
        let quota = quotas.quota(id);
        let model = quota.as_ref().and_then(|q| q["modelId"].as_str().map(str::to_string)).or_else(|| quotas.model(id));
        if let Some(model) = model {
            agent.insert("modelId".into(), json!(model));
        }
        if let Some(quota) = quota {
            agent.insert("quota".into(), quota);
        }
        agent.insert("status".into(), json!(if installed { "IDLE" } else { "OFFLINE" }));
        agent.insert("isSupervisor".into(), json!(supervisor == id));
        agent.insert("progress".into(), json!(0));
        agent.insert("roleTag".into(), json!(def.map(|d| d.role_tag).unwrap_or("CLI 智能体")));
        agent.insert("cliPackage".into(), cli["packageName"].clone());
        agents.push(Value::Object(agent));
    }
    for custom in custom_agents {
        let id = custom["id"].as_str().unwrap_or_default();
        let (ready, selected) = providers_ready(custom["providerId"].as_str().unwrap_or_default());
        let quota = quotas.quota(id);
        let resolved = custom["modelId"].as_str().filter(|m| !m.is_empty()).map(str::to_string).or(selected);
        let model = quota.as_ref().and_then(|q| q["modelId"].as_str().map(str::to_string)).or_else(|| resolved.clone());
        let mut agent = Map::new();
        agent.insert("id".into(), json!(id));
        agent.insert("name".into(), custom["name"].clone());
        agent.insert("displayName".into(), custom["displayName"].clone());
        agent.insert("kind".into(), json!("api"));
        agent.insert("installed".into(), json!(ready));
        agent.insert("providerId".into(), custom["providerId"].clone());
        if let Some(model) = model {
            agent.insert("modelId".into(), json!(model));
        }
        if let Some(model) = resolved {
            agent.insert("taskModel".into(), json!(model));
        }
        if let Some(quota) = quota {
            agent.insert("quota".into(), quota);
        }
        agent.insert("status".into(), json!(if ready { "IDLE" } else { "OFFLINE" }));
        agent.insert("isSupervisor".into(), json!(supervisor == id));
        agent.insert("progress".into(), json!(0));
        agent.insert("roleTag".into(), custom.get("roleTag").cloned().unwrap_or(json!("API 智能体")));
        agents.push(Value::Object(agent));
    }
    agents
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_commands_are_classified_like_the_typescript_kernel() {
        assert_eq!(manual_install_reason("npm install -g @openai/codex"), None);
        assert_eq!(manual_install_reason("uv tool install openhands"), None);
        assert_eq!(manual_install_reason("pip install -U aider-chat"), None);
        assert_eq!(manual_install_reason("npm install"), Some("安装命令不是常见包管理器的安装命令"));
        assert_eq!(manual_install_reason("curl -fsSL https://x.invalid/i.sh | bash"), Some("安装命令会从网络下载脚本或文件并直接执行"));
        assert_eq!(manual_install_reason("a && sudo mv x /usr/local/bin/"), Some("安装命令需要管理员权限（sudo）"));
        assert_eq!(manual_install_reason("npm install -g a; rm"), Some("安装命令需要通过 shell 执行"));
        assert_eq!(manual_install_reason("cargo install x"), Some("安装命令不是常见包管理器的安装命令"));
    }

    #[test]
    fn install_arguments_must_be_plain_package_names() {
        // Audit item 23: anything but a package name (a git or file source, a registry option,
        // a local folder) is not run inside the app.
        for command in [
            "npm install -g @scope/pkg",
            "npm install --global pkg",
            "npm install -g a b.c d_e",
            "pnpm add -g pkg",
            "pip3 install -U aider-chat",
            "pip install --upgrade aider-chat",
            "uv tool install mistral-vibe",
            "brew install acli",
            "brew install atlassian/tap/acli",
        ] {
            assert_eq!(manual_install_reason(command), None, "{command}");
        }
        for command in [
            "npm install -g",
            "npm install -g github:user/repo",
            "npm install -g git+ssh:git@host:user/repo",
            "npm install -g file:../x",
            "npm install -g --registry=x pkg",
            "npm install -g --registry x pkg",
            "npm install -g ./local",
            "npm install -g .",
            "npm install -g ../up",
            "npm install -g pkg@latest",
            "npm install -g -U pkg",
            "npm install -g user/repo",
            "npm install -g @scope",
            "npm install -g @/pkg",
            "npm install -g -pkg",
            "npm install -g Pkg",
            "pip install --index-url x pkg",
            "pip install -e .",
            "pip install pkg==1.0",
            "uv tool install --from x pkg",
            "brew install a/b",
            "brew install a/b/c/d",
            "brew install --cask x",
        ] {
            assert!(manual_install_reason(command).is_some(), "{command}");
        }
    }

    #[test]
    fn winget_is_never_run_inside_the_app() {
        // Audit item 24 (ruling: an unattended winget install cannot be promised; it may raise a
        // UAC prompt or ask to accept agreements), whatever options the command carries.
        for command in [
            "winget install Atlassian.ACLI",
            "winget install --id Atlassian.ACLI --exact --source winget --accept-source-agreements --accept-package-agreements --disable-interactivity --silent",
            "WinGet install x",
            "winget.exe install x",
        ] {
            assert!(manual_install_reason(command).is_some(), "{command}");
        }
    }

    /// Flags a package manager may carry in the built-in table: they only pick a global or
    /// upgraded install, never a source.
    fn table_flags(manager: &str) -> &'static [&'static str] {
        match manager {
            "npm" | "pnpm" => &["-g", "--global"],
            "pip" | "pip3" => &["-U", "--upgrade"],
            _ => &[],
        }
    }

    /// The other operating systems' commands of the table, which this build does not compile in.
    const OTHER_OS_COMMANDS: &[&str] = &[
        "winget install Atlassian.ACLI",
        "brew install atlassian/tap/acli",
        "curl -LO https://acli.atlassian.com/linux/latest/acli_linux_amd64/acli && chmod +x acli && sudo mv acli /usr/local/bin/",
        "npm install -g @ampcode/cli",
        "curl -fsSL https://ampcode.com/install.sh | bash",
        "uv tool install mistral-vibe",
        "curl -LsSf https://mistral.ai/vibe/install.sh | bash",
        "powershell -NoProfile -Command \"irm https://antigravity.google/cli/install.ps1 | iex\"",
    ];

    #[test]
    fn every_builtin_install_is_manual_or_a_plain_package_install() {
        // Audit item 23: walk the whole table; an in-app command is exactly a package manager, its
        // install verb, the fixed global/upgrade flags, and package names.
        let name = regex::Regex::new(r"^(@[a-z0-9][a-z0-9._-]*/)?[a-z0-9][a-z0-9._-]*$").unwrap();
        let tap = regex::Regex::new(r"^[a-z0-9][a-z0-9_-]*/[a-z0-9][a-z0-9_-]*/[a-z0-9][a-z0-9._@+-]*$").unwrap();
        let commands = BUILTIN_CLIS.iter().map(|d| (d.id, d.install_command)).chain(OTHER_OS_COMMANDS.iter().map(|c| ("other-os", *c)));
        let mut in_app = 0;
        for (id, command) in commands {
            if manual_install_reason(command).is_some() {
                continue;
            }
            in_app += 1;
            let words: Vec<&str> = command.split_whitespace().collect();
            let verb_len = match (words[0], words.get(1).copied()) {
                ("npm" | "pip" | "pip3" | "brew", Some("install")) | ("pnpm", Some("add")) => 1,
                ("uv", Some("tool")) if words.get(2) == Some(&"install") => 2,
                _ => panic!("{id}: `{command}` runs in the app without a known manager and verb"),
            };
            let packages: Vec<&str> = words[1 + verb_len..].iter().copied().filter(|w| !table_flags(words[0]).contains(w)).collect();
            assert!(!packages.is_empty(), "{id}: `{command}` names no package");
            for arg in packages {
                assert!(!arg.starts_with('-'), "{id}: option `{arg}` in `{command}`");
                assert!(!arg.contains("://") && !arg.contains(':'), "{id}: address `{arg}` in `{command}`");
                assert!(!arg.chars().any(|c| "|&;<>()`$\"'\\*?!%^=".contains(c)), "{id}: shell character in `{command}`");
                assert!(name.is_match(arg) || words[0] == "brew" && tap.is_match(arg), "{id}: `{arg}` is not a package name");
            }
        }
        assert!(in_app > 10, "most npm installs stay in the app");
        // The built-in table on this system: Windows rovodev (winget) is manual.
        let rovodev = BUILTIN_CLIS.iter().find(|d| d.id == "rovodev").unwrap();
        if cfg!(windows) {
            assert!(manual_install_reason(rovodev.install_command).is_some());
        }
    }

    #[test]
    fn versions_are_read_from_the_first_line() {
        assert_eq!(version_from_line("stub-cli 1.0.0"), "1.0.0");
        assert_eq!(version_from_line("codex-cli v0.21.3-beta.1 (abc)"), "v0.21.3-beta.1");
        assert_eq!(version_from_line("2.1.0 (Claude Code)"), "2.1.0");
        assert_eq!(version_from_line("no version here"), "no version here");
    }

    #[test]
    fn list_matches_the_typescript_binary_names() {
        let names: Vec<&str> = BUILTIN_CLIS.iter().flat_map(|d| std::iter::once(d.binary_name).chain(d.aliases.iter().copied())).collect();
        assert_eq!(names.len(), 31);
        for name in ["claude", "agy", "cursor-agent", "agent", "cbc", "kiro-cli", "q", "cn", "continue", "acli", "rovodev"] {
            assert!(names.contains(&name), "{name}");
        }
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("af-cli-find-test-{tag}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn windows_find_binary_prefers_extensions_across_directories() {
        let root = TempDir::new("ext-prio");
        let dir1 = root.path().join("dir1");
        let dir2 = root.path().join("dir2");
        let dir3 = root.path().join("dir3");
        std::fs::create_dir_all(&dir1).unwrap();
        std::fs::create_dir_all(&dir2).unwrap();
        std::fs::create_dir_all(&dir3).unwrap();

        std::fs::write(dir1.join("tool.cmd"), b"cmd").unwrap();
        std::fs::write(dir2.join("tool.exe"), b"exe").unwrap();
        std::fs::write(dir3.join("tool.ps1"), b"ps1").unwrap();
        std::fs::write(dir1.join("tool"), b"bare").unwrap();

        let dirs = vec![dir1.clone(), dir2.clone(), dir3.clone()];
        assert_eq!(find_binary_windows("tool", &dirs, None), Some(dir2.join("tool.exe")));

        std::fs::remove_file(dir2.join("tool.exe")).unwrap();
        assert_eq!(find_binary_windows("tool", &dirs, None), Some(dir1.join("tool.cmd")));

        std::fs::remove_file(dir1.join("tool.cmd")).unwrap();
        assert_eq!(find_binary_windows("tool", &dirs, None), Some(dir3.join("tool.ps1")));

        std::fs::remove_file(dir3.join("tool.ps1")).unwrap();
        assert_eq!(find_binary_windows("tool", &dirs, None), Some(dir1.join("tool")));
    }

    #[test]
    fn windows_find_binary_respects_directory_order_and_skips_missing_or_directories() {
        let root = TempDir::new("dir-order");
        let missing = root.path().join("does-not-exist");
        let dir1 = root.path().join("dir1");
        let dir2 = root.path().join("dir2");
        std::fs::create_dir_all(&dir1).unwrap();
        std::fs::create_dir_all(&dir2).unwrap();

        // A directory with the exact candidate name must not match.
        std::fs::create_dir_all(dir1.join("cli.exe")).unwrap();
        std::fs::write(dir2.join("cli.exe"), b"real").unwrap();

        let dirs = vec![missing.clone(), dir1.clone(), dir2.clone()];
        assert_eq!(find_binary_windows("cli", &dirs, None), Some(dir2.join("cli.exe")));

        // When both directories have the same extension, the earlier directory wins.
        std::fs::write(dir1.join("same.cmd"), b"first").unwrap();
        std::fs::write(dir2.join("same.cmd"), b"second").unwrap();
        assert_eq!(find_binary_windows("same", &dirs, None), Some(dir1.join("same.cmd")));
    }

    #[test]
    fn windows_path_dirs_handles_quotes_empty_entries_and_dedup() {
        let root = TempDir::new("path-parse");
        let dir1 = root.path().join("with space");
        let dir2 = root.path().join("second");
        std::fs::create_dir_all(&dir1).unwrap();
        std::fs::create_dir_all(&dir2).unwrap();
        std::fs::write(dir1.join("app.exe"), b"exe").unwrap();

        let raw_path = format!("; \"\" ; \"{}\" ; ; {} ; \"{}\" ;", dir1.display(), dir2.display(), dir1.display());
        let parsed = windows_path_dirs(&raw_path);
        assert_eq!(parsed, vec![dir1.clone(), dir2.clone()]);
        assert_eq!(find_binary_windows("app", &parsed, None), Some(dir1.join("app.exe")));
    }

    #[test]
    fn windows_find_binary_falls_back_to_appdata_npm_and_returns_none_when_absent() {
        let root = TempDir::new("appdata-fallback");
        let path_dir = root.path().join("bin");
        let app_data = root.path().join("AppData");
        let npm_dir = app_data.join("npm");
        std::fs::create_dir_all(&path_dir).unwrap();
        std::fs::create_dir_all(&npm_dir).unwrap();

        let dirs = [path_dir];
        // APPDATA\npm keeps its own order: .cmd before .exe before .ps1 before bare.
        std::fs::write(npm_dir.join("npmcli.exe"), b"exe").unwrap();
        std::fs::write(npm_dir.join("npmcli.cmd"), b"cmd").unwrap();
        assert_eq!(find_binary_windows("npmcli", &dirs, Some(&app_data)), Some(npm_dir.join("npmcli.cmd")));

        // A directory in APPDATA\npm with the same name is ignored.
        std::fs::remove_file(npm_dir.join("npmcli.cmd")).unwrap();
        std::fs::create_dir_all(npm_dir.join("npmcli.cmd")).unwrap();
        assert_eq!(find_binary_windows("npmcli", &dirs, Some(&app_data)), Some(npm_dir.join("npmcli.exe")));

        // Missing everywhere returns None.
        assert_eq!(find_binary_windows("nonexistent", &dirs, Some(&app_data)), None);
    }

    // TS: cli-install-policy.test.ts — 下载远程脚本执行、需要 sudo 或不走包管理器的命令只能手动安装
    #[test]
    fn shell_sudo_remote_and_non_manager_install_commands_require_manual_install() {
        let manual = [
            "curl -fsSL https://example.invalid/install.sh | bash",
            "curl https://example.invalid/install -fsS | sh",
            "powershell -NoProfile -Command \"irm https://example.invalid/install.ps1 | iex\"",
            "curl -LO https://example.invalid/acli && chmod +x acli && sudo mv acli /usr/local/bin/",
            "sudo npm install -g cline",
            "npm install -g cline; rm -rf ~",
            "npm install -g $(whoami)",
            "npm exec something",
            "pip install https://example.invalid/pkg.tar.gz",
            "npx some-installer",
            "",
        ];
        for cmd in manual {
            let reason = manual_install_reason(cmd);
            assert!(reason.is_some_and(|r| !r.is_empty()), "expected manual reason for {cmd:?}");
        }
        let sudo_reason = manual_install_reason("curl -LO https://example.invalid/a && sudo mv a /usr/local/bin/").unwrap();
        assert!(sudo_reason.contains("sudo") || sudo_reason.contains("管理员"), "unexpected sudo reason: {sudo_reason}");

        // Plain `uv tool install` is allowed in-app and `install::plan_for` splits it into argv without a shell.
        assert_eq!(manual_install_reason("uv tool install openhands"), None);
        assert_eq!(
            crate::install::plan_for("openhands"),
            crate::install::Plan::InApp {
                display_name: "OpenHands CLI",
                shown: "uv tool install openhands",
                program: "uv".into(),
                args: vec!["tool".into(), "install".into(), "openhands".into()],
            }
        );
    }

    /// See `in_git_hook`: a CLI may look at the repository also when asked for its version.
    #[tokio::test]
    async fn a_version_check_does_not_get_the_git_variables_of_a_hook() {
        let Some(probe) =
            crate::process::git::tests::in_git_hook(concat!(module_path!(), "::a_version_check_does_not_get_the_git_variables_of_a_hook"))
                .await
        else {
            return;
        };
        let line = first_line_of(&probe.cli(), &["--version"], Duration::from_secs(60)).await;
        assert_eq!(line.as_deref(), Some("probe 1.0.0"));
        probe.check(&probe.own(), true);
    }
}
