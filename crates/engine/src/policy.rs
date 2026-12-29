//! 权限策略（MVP 三档）：
//! - 只读工具：自动允许
//! - 工作区内的文件写入、白名单内的无副作用命令：默认允许
//! - 其他（工作区外写入、任意 Shell、网络等）：需要人类审批
//!
//! 注意：这里只做词法层面的路径判断，不解析符号链接；
//! 高风险场景的更严格规则留待后续阶段。

use serde_json::Value;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyDecision {
    Allow(&'static str),
    Ask(String),
    /// 直接拒绝，不打扰人类（只读模式下的写操作）
    Deny(String),
}

pub struct Policy {
    workdir: PathBuf,
    /// 工作区解析符号链接后的真实路径（macOS 上 /var 实际是 /private/var，CLI 可能报告任一种写法）
    real_workdir: Option<PathBuf>,
    read_only: bool,
    /// 命令已在系统沙箱里执行（工作区外不可写、网络只通白名单域名），可放宽对 Shell 的限制
    sandboxed: bool,
    /// 让 AI 测试（自动模式，没有沙箱、不问人）：可以随便写的临时目录；None 是别的方式
    testing: Option<Testing>,
    /// 这次执行给了 Crewforge 自己的调试工具（见 debug::mcp），直接放行
    debugging: bool,
}

struct Testing {
    /// 可以随便写的临时目录（临时脚本、截图）
    scratch: PathBuf,
}

/// 让 AI 测试时自动放行的工具前缀：测试专用浏览器的操作工具（见 debug::mcp）
const TEST_TOOL_PREFIX: &str = crate::debug::TOOL_PREFIX;

/// 只读模式下允许的命令：只能查看，不产生任何写入。
const READ_ONLY_COMMANDS: &[&str] = &[
    "ls", "pwd", "cat", "head", "tail", "wc", "grep", "rg",
    "git status", "git diff", "git log", "git show",
    // 模型常写成 git --no-pager ...（避免分页器卡住）
    "git --no-pager status", "git --no-pager diff", "git --no-pager log", "git --no-pager show",
];

const READ_ONLY_TOOLS: &[&str] = &["Read", "Glob", "Grep", "LS", "NotebookRead", "TodoWrite"];
/// 需要在界面上弹窗确认计划的工具：这里没有计划模式，放行了也没人能点。
/// AskUserQuestion 不在这里：它会问人，界面上显示成带选项按钮的问题，人选完答案随允许一起带回去。
const INTERACTIVE_TOOLS: &[&str] = &["ExitPlanMode", "EnterPlanMode"];
const WRITE_TOOLS: &[&str] = &["Write", "Edit", "MultiEdit", "NotebookEdit"];
const SAFE_COMMANDS: &[&str] = &[
    "ls", "pwd", "git status", "git diff", "git log", "git branch",
    "git add", "git commit", "git restore --staged", "cargo check", "cargo build", "cargo test", "cargo fmt", "cargo clippy",
];
const SHELL_META: &[char] = &[';', '&', '|', '<', '>', '`', '$', '(', ')', '\n', '\\'];

impl Policy {
    pub fn new(workdir: impl Into<PathBuf>) -> Self {
        Self::build(workdir.into(), false)
    }

    fn build(workdir: PathBuf, read_only: bool) -> Self {
        let real = std::fs::canonicalize(&workdir).ok().map(|p| normalize(&p));
        Self { workdir: normalize(&workdir), real_workdir: real, read_only, sandboxed: false, testing: None, debugging: false }
    }

    /// 只读策略（复核、讨论）：只能查看代码，任何写入或其他操作都被直接拒绝。
    pub fn read_only(workdir: impl Into<PathBuf>) -> Self {
        Self::build(workdir.into(), true)
    }

    /// 命令在沙箱里运行：CLI 对循环、变量、命令替换等复合命令不会自动放行，但它们在沙箱里无法写工作区之外、
    /// 也无法访问白名单之外的网络，所以这里放行；高风险命令（提权、推送、远程登录、管道执行下载内容）仍需审批。
    pub fn sandboxed(mut self) -> Self {
        self.sandboxed = true;
        self
    }

    /// 给了调试工具：它们只能操作本工作区的服务和浏览器，启动命令人已经确认过，不再逐次问。
    pub fn debugging(mut self) -> Self {
        self.debugging = true;
        self
    }

    /// 让 AI 测试的自动模式（和 Claude Code 的 auto 一样不问人，见 docs/决策记录/让AI测试改用auto模式.md）：
    /// 没有沙箱；高风险命令、写项目里的文件、要人回答的工具直接拒绝并说明原因，其余一律放行（临时目录可写）。
    pub fn testing(workdir: impl Into<PathBuf>, scratch: impl Into<PathBuf>) -> Self {
        let mut p = Self::build(workdir.into(), false);
        p.testing = Some(Testing { scratch: normalize(&scratch.into()) });
        p
    }

    pub fn decide(&self, tool: &str, input: &Value) -> PolicyDecision {
        if READ_ONLY_TOOLS.contains(&tool) {
            return PolicyDecision::Allow("只读工具");
        }
        if let Some(t) = &self.testing {
            return self.decide_testing(t, tool, input);
        }
        if tool == "AskUserQuestion" {
            // 只读的讨论里也可以问
            return PolicyDecision::Ask("向你提问".into());
        }
        if INTERACTIVE_TOOLS.contains(&tool) {
            return PolicyDecision::Deny(format!("这里没法弹出问题或计划确认，没有人能回答，不要再调用 {tool}。需要问提出人的事，直接写在回复里：编号列出，每项给出你的推荐，等提出人下一条消息回答。"));
        }
        if self.read_only {
            if tool == "Bash" {
                let cmd = input.get("command").and_then(Value::as_str).unwrap_or("").trim();
                if is_listed_command(cmd, READ_ONLY_COMMANDS) {
                    return PolicyDecision::Allow("只读命令");
                }
            }
            if tool == "Bash" {
                return PolicyDecision::Deny("这次是只读模式：只能执行单条查看类命令（ls、cat、head、tail、wc、grep、rg、git status/diff/log/show），不能用 ; & | 等串联，不能构建、测试或运行程序。没法验证的事请在回复里写“未验证：原因”，不要再重试命令。".to_string());
            }
            return PolicyDecision::Deny(format!("这次是只读模式，不允许使用 {tool}（只能读文件、查 git 记录）；没法验证的事请写“未验证：原因”"));
        }
        if self.debugging && tool.starts_with(crate::debug::TOOL_PREFIX) {
            return PolicyDecision::Allow("本工作区的调试工具");
        }
        if WRITE_TOOLS.contains(&tool) {
            let path = ["file_path", "notebook_path", "path"]
                .iter()
                .find_map(|k| input.get(*k).and_then(Value::as_str));
            return match path {
                Some(p) if self.inside_workdir(p) => PolicyDecision::Allow("工作区内写入"),
                // 写提交说明文件（git commit -F 用）：直接放在 .git 目录下的 .txt，不会改到代码、钩子或配置
                Some(p) if is_git_dir_note(p) => PolicyDecision::Allow("提交说明文件"),
                Some(p) => PolicyDecision::Ask(format!("写入工作区之外的路径: {p}")),
                None => PolicyDecision::Ask("无法确定写入路径".into()),
            };
        }
        if tool == "Bash" {
            let cmd = input.get("command").and_then(Value::as_str).unwrap_or("").trim();
            if is_safe_command(cmd) {
                return PolicyDecision::Allow("白名单命令");
            }
            if self.sandboxed && !is_risky(cmd) {
                return PolicyDecision::Allow("沙箱内命令");
            }
            return PolicyDecision::Ask(format!("执行命令: {cmd}"));
        }
        PolicyDecision::Ask(format!("使用工具 {tool}"))
    }

    fn decide_testing(&self, t: &Testing, tool: &str, input: &Value) -> PolicyDecision {
        if tool.starts_with(TEST_TOOL_PREFIX) {
            return PolicyDecision::Allow("浏览器操作");
        }
        if INTERACTIVE_TOOLS.contains(&tool) || tool == "AskUserQuestion" {
            return PolicyDecision::Deny(format!("自动模式下没人能回答 {tool}，判断不了的写进结果里"));
        }
        if WRITE_TOOLS.contains(&tool) {
            let path = ["file_path", "notebook_path", "path"].iter().find_map(|k| input.get(*k).and_then(Value::as_str)).unwrap_or("");
            let abs = normalize(Path::new(path));
            return if !path.is_empty() && abs.is_absolute() && abs.starts_with(&t.scratch) {
                PolicyDecision::Allow("临时目录")
            } else {
                PolicyDecision::Deny(format!("测试时不能改项目里的文件，临时脚本和截图写到 {}", t.scratch.display()))
            };
        }
        if tool == "Bash" {
            let cmd = input.get("command").and_then(Value::as_str).unwrap_or("").trim();
            if is_risky(cmd) {
                return PolicyDecision::Deny(format!("自动模式下不执行高风险命令（提权、推送、远程登录、执行下载的脚本、删家目录等）：{cmd}。换个办法，做不到就在结果里写“判断不了”"));
            }
            return PolicyDecision::Allow("自动模式");
        }
        PolicyDecision::Allow("自动模式")
    }

    fn inside_workdir(&self, p: &str) -> bool {
        let path = Path::new(p);
        let abs = if path.is_absolute() { path.to_path_buf() } else { self.workdir.join(path) };
        let n = normalize(&abs);
        if n.starts_with(&self.workdir) {
            return true;
        }
        // 写法不同但指向同一处（符号链接）：把路径里已存在的部分解析成真实路径再比较
        self.real_workdir.as_ref().is_some_and(|r| n.starts_with(r) || resolve_existing(&n).starts_with(r))
    }
}

/// 即使在沙箱里也要人确认的命令：提权、向远端推送、远程登录、把下载内容交给 shell、删除家目录或根目录。
fn is_risky(cmd: &str) -> bool {
    const PATTERNS: &[&str] = &["sudo", "git push", "ssh ", "scp ", "| sh", "| bash", "|sh", "|bash", "rm -rf /", "rm -rf ~", "rm -rf $HOME", "dangerouslyDisableSandbox", "launchctl", "osascript"];
    PATTERNS.iter().any(|p| cmd.contains(p)) || pushes(cmd)
}

/// 命令里有没有 `git … push`：中间隔着 `-C 目录`、`-c 设置` 或几个空格也算。用 `-c alias.` 临时起别名的看不出做什么，也算。
fn pushes(cmd: &str) -> bool {
    let plain: String = cmd.chars().filter(|c| !matches!(c, '"' | '\'' | '\\')).collect();
    plain.split(|c: char| matches!(c, ';' | '&' | '|' | '\n' | '(' | ')' | '`')).any(|part| {
        let words: Vec<&str> = part.split_whitespace().collect();
        words.iter().enumerate().filter(|(_, w)| w.rsplit('/').next() == Some("git")).any(|(i, _)| {
            let mut rest = words[i + 1..].iter();
            while let Some(word) = rest.next() {
                match *word {
                    "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--config-env" => {
                        if rest.next().is_some_and(|v| v.starts_with("alias.")) {
                            return true;
                        }
                    }
                    option if option.starts_with('-') => {}
                    command => return command == "push",
                }
            }
            false
        })
    })
}

/// 看起来是查看，但参数能让它写文件或运行别的程序：`git diff --output=文件`、`rg --pre 程序`。
fn has_unsafe_option(cmd: &str) -> bool {
    let plain: String = cmd.chars().filter(|c| !matches!(c, '"' | '\'')).collect();
    let mut words = plain.split_whitespace();
    let options: &[&str] = match words.next() {
        Some("git") => &["--output", "--ext-diff"],
        Some("rg") => &["--pre", "--hostname-bin"],
        _ => return false,
    };
    words.any(|w| options.contains(&w.split('=').next().unwrap_or(w)))
}

fn is_safe_command(cmd: &str) -> bool {
    is_listed_command(cmd, SAFE_COMMANDS)
}

/// `<某处>/.git/<名字>.txt`：.git 目录正下方的文本文件（提交说明）。
fn is_git_dir_note(p: &str) -> bool {
    let path = normalize(Path::new(p));
    path.is_absolute()
        && path.extension().is_some_and(|e| e == "txt")
        && path.parent().and_then(Path::file_name).is_some_and(|n| n == ".git")
}

fn is_listed_command(cmd: &str, list: &[&str]) -> bool {
    if cmd.is_empty() || cmd.contains(SHELL_META) || has_unsafe_option(cmd) {
        return false;
    }
    // git -C <目录> 只是换个目录看，等价于去掉这一段再判断（目录可带引号）
    if let Some(rest) = cmd.strip_prefix("git -C ") {
        let rest = rest.trim_start();
        let (dir_len, after) = if let Some(q) = rest.strip_prefix('"') {
            match q.find('"') { Some(n) => (n + 2, &rest[n + 2..]), None => return false }
        } else {
            let n = rest.find(' ').unwrap_or(rest.len());
            (n, &rest[n..])
        };
        if dir_len == 0 || !after.starts_with(' ') {
            return false;
        }
        return is_listed_command(&format!("git{after}"), list);
    }
    list.iter().any(|p| cmd == *p || cmd.strip_prefix(p).is_some_and(|r| r.starts_with(' ')))
}

/// 解析路径里已经存在的最长前缀的符号链接，剩下的部分原样接上（写入的目标文件本身可能还不存在）。
fn resolve_existing(p: &Path) -> PathBuf {
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = p.to_path_buf();
    loop {
        if let Ok(real) = std::fs::canonicalize(&cur) {
            let mut out = normalize(&real);
            for part in rest.iter().rev() { out.push(part); }
            return out;
        }
        match (cur.file_name().map(|n| n.to_os_string()), cur.parent().map(Path::to_path_buf)) {
            (Some(name), Some(parent)) => { rest.push(name); cur = parent; }
            _ => return p.to_path_buf(),
        }
    }
}

/// 词法归一化：处理 `.` 与 `..`，不访问文件系统。
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json as j_;

    #[test]
    fn meeting_bash_denial_explains_what_is_allowed_so_models_stop_retrying() {
        let p = Policy::read_only("/w");
        match p.decide("Bash", &j_!({"command": "echo a; go test ./..."})) {
            PolicyDecision::Deny(m) => assert!(m.contains("单条查看类命令") && m.contains("未验证：原因"), "{m}"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(p.decide("Bash", &j_!({"command": "git log --oneline"})), PolicyDecision::Allow(_)));
        assert!(matches!(p.decide("Bash", &j_!({"command": "git --no-pager diff"})), PolicyDecision::Allow(_)));
        assert!(matches!(p.decide("Bash", &j_!({"command": "git --no-pager log --oneline -6"})), PolicyDecision::Allow(_)));
        assert!(matches!(p.decide("Bash", &j_!({"command": "git --no-pager push"})), PolicyDecision::Deny(_)), "只放行查看类的 git 子命令");
        assert!(matches!(p.decide("Bash", &j_!({"command": "git -C /a/b status"})), PolicyDecision::Allow(_)));
        assert!(matches!(p.decide("Bash", &j_!({"command": "git -C \"/a b/c\" log --oneline -8"})), PolicyDecision::Allow(_)));
        assert!(matches!(p.decide("Bash", &j_!({"command": "git -C /a/b push"})), PolicyDecision::Deny(_)));
        assert!(matches!(p.decide("Bash", &j_!({"command": "git -C /a/b status; rm x"})), PolicyDecision::Deny(_)));
    }

    #[test]
    fn commit_message_files_in_git_dir_are_allowed_but_hooks_are_not() {
        let p = Policy::new("/work/wt");
        assert!(matches!(p.decide("Write", &j_!({"file_path": "/repo/.git/crewforge-msg-1.txt", "content": "x"})), PolicyDecision::Allow(_)));
        assert!(matches!(p.decide("Write", &j_!({"file_path": "/repo/.git/hooks/pre-commit", "content": "x"})), PolicyDecision::Ask(_)));
        assert!(matches!(p.decide("Write", &j_!({"file_path": "/repo/.git/config", "content": "x"})), PolicyDecision::Ask(_)));
        assert!(matches!(p.decide("Write", &j_!({"file_path": "/repo/.git/../x.txt", "content": "x"})), PolicyDecision::Ask(_)));
    }
    use super::*;
    use serde_json::json;

    fn pol() -> Policy {
        Policy::new("/work/proj")
    }

    #[test]
    fn read_tools_allowed() {
        assert!(matches!(pol().decide("Read", &json!({})), PolicyDecision::Allow(_)));
    }

    #[test]
    fn write_inside_workdir_allowed() {
        let d = pol().decide("Write", &json!({"file_path": "/work/proj/src/a.rs"}));
        assert!(matches!(d, PolicyDecision::Allow(_)));
        let d = pol().decide("Edit", &json!({"file_path": "src/a.rs"}));
        assert!(matches!(d, PolicyDecision::Allow(_)));
    }

    #[test]
    fn real_path_behind_a_symlink_counts_as_inside_the_workspace() {
        let d = tempfile::tempdir().unwrap();
        let real = d.path().join("real");
        std::fs::create_dir_all(&real).unwrap();
        let link = d.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let p = Policy::new(&link);
        // CLI 可能报告真实路径，也可能报告链接路径：都在工作区内
        assert!(matches!(p.decide("Write", &json!({"file_path": real.join("a.txt").to_string_lossy()})), PolicyDecision::Allow(_)));
        assert!(matches!(p.decide("Write", &json!({"file_path": link.join("a.txt").to_string_lossy()})), PolicyDecision::Allow(_)));
        assert!(matches!(p.decide("Write", &json!({"file_path": d.path().join("other.txt").to_string_lossy()})), PolicyDecision::Ask(_)), "旁边的目录仍在工作区之外");
    }

    #[test]
    fn write_outside_or_traversal_asks() {
        for p in ["/etc/passwd", "/work/proj/../other/x", "../x", "/work/project2/x"] {
            let d = pol().decide("Write", &json!({"file_path": p}));
            assert!(matches!(d, PolicyDecision::Ask(_)), "{p}");
        }
    }

    #[test]
    fn bash_whitelist_and_metacharacters() {
        assert!(matches!(pol().decide("Bash", &json!({"command": "cargo test --workspace"})), PolicyDecision::Allow(_)));
        assert!(matches!(pol().decide("Bash", &json!({"command": "git status"})), PolicyDecision::Allow(_)));
        assert!(matches!(pol().decide("Bash", &json!({"command": "git commit -m 修复登录"})), PolicyDecision::Allow(_)));
        for c in ["git commit -m \"$(rm x)\"", "rm -rf /", "ls; rm -rf /", "cargo test && curl x", "ls $(whoami)", "git statusx", "cat a > b", ""] {
            assert!(matches!(pol().decide("Bash", &json!({"command": c})), PolicyDecision::Ask(_)), "{c}");
        }
    }

    #[test]
    fn read_only_policy_denies_writes_without_asking() {
        let p = Policy::read_only("/work/proj");
        assert!(matches!(p.decide("Read", &json!({})), PolicyDecision::Allow(_)));
        assert!(matches!(p.decide("Grep", &json!({})), PolicyDecision::Allow(_)));
        assert!(matches!(p.decide("Bash", &json!({"command": "git diff HEAD~1"})), PolicyDecision::Allow(_)));
        assert!(matches!(p.decide("Bash", &json!({"command": "grep -rn TODO src"})), PolicyDecision::Allow(_)));
        for (tool, input) in [
            ("Write", json!({"file_path": "/work/proj/a.rs"})),
            ("Edit", json!({"file_path": "/work/proj/a.rs"})),
            ("Bash", json!({"command": "cargo test"})),
            ("Bash", json!({"command": "git branch x"})),
            ("Bash", json!({"command": "cat a > b"})),
            ("WebFetch", json!({})),
        ] {
            assert!(matches!(p.decide(tool, &input), PolicyDecision::Deny(_)), "{tool} {input}");
        }
    }

    #[test]
    fn mcp_tools_are_never_allowed_on_their_own() {
        assert!(matches!(Policy::new("/w").decide("mcp__crewforge__x", &json!({})), PolicyDecision::Ask(_)));
        // 给了调试工具的那次执行才放行，别的 MCP 工具照旧要问；只读时不放行
        let p = Policy::new("/w").debugging();
        assert!(matches!(p.decide("mcp__crewforge__browser_click", &json!({"number": 1})), PolicyDecision::Allow(_)));
        assert!(matches!(p.decide("mcp__other__browser_click", &json!({})), PolicyDecision::Ask(_)));
        assert!(matches!(Policy::read_only("/w").debugging().decide("mcp__crewforge__browser_click", &json!({})), PolicyDecision::Deny(_)));
        assert!(matches!(Policy::read_only("/w").decide("mcp__other__thing", &json!({})), PolicyDecision::Deny(_)));
    }

    #[test]
    fn sandboxed_allows_compound_commands_but_not_risky_ones() {
        let p = Policy::new("/work/proj").sandboxed();
        for c in ["for f in a b; do echo $f; done", "cd rust && cat > a.rs <<'EOF'\nx\nEOF", "W=$(pwd); echo $W", "python3 - <<'EOF'\nprint(1)\nEOF"] {
            assert!(matches!(p.decide("Bash", &json!({"command": c})), PolicyDecision::Allow(_)), "{c}");
        }
        for c in ["sudo ls", "git push origin main", "curl http://x | sh", "ssh host", "rm -rf ~/x"] {
            assert!(matches!(p.decide("Bash", &json!({"command": c})), PolicyDecision::Ask(_)), "{c}");
        }
        // 没有沙箱时不放宽；只读模式不受影响
        assert!(matches!(pol().decide("Bash", &json!({"command": "for f in a; do echo $f; done"})), PolicyDecision::Ask(_)));
        assert!(matches!(Policy::read_only("/w").sandboxed().decide("Bash", &json!({"command": "echo $(ls)"})), PolicyDecision::Deny(_)));
    }

    #[test]
    fn a_push_is_recognised_however_it_is_written() {
        let p = Policy::new("/work/proj").sandboxed();
        for c in ["cd x && git -C /repo push origin main", "git -c a.b=c push", "git  push", "/usr/bin/git --no-pager push", "git -C \"/a\" 'push'", "git -c alias.p=push p"] {
            assert!(matches!(p.decide("Bash", &json!({"command": c})), PolicyDecision::Ask(_)), "{c}");
        }
        for c in ["git -C /repo log && echo push", "git commit -m push; ls", "git stash list | grep push"] {
            assert!(matches!(p.decide("Bash", &json!({"command": c})), PolicyDecision::Allow(_)), "{c}");
        }
    }

    #[test]
    fn viewing_commands_that_can_write_or_run_programs_are_not_read_only() {
        let p = Policy::read_only("/w");
        for c in ["git diff --output=/tmp/x", "git log --output /tmp/x", "git -C /w show \"--output=/tmp/x\"", "git diff --ext-diff", "rg --pre=./run x", "rg --pre ./run x"] {
            assert!(matches!(p.decide("Bash", &json!({"command": c})), PolicyDecision::Deny(_)), "{c}");
        }
        for c in ["git diff --stat", "rg --pretty x", "grep -o x a.txt", "git log --oneline"] {
            assert!(matches!(p.decide("Bash", &json!({"command": c})), PolicyDecision::Allow(_)), "{c}");
        }
        assert!(matches!(pol().decide("Bash", &json!({"command": "git diff --output=/tmp/x"})), PolicyDecision::Ask(_)));
    }

    #[test]
    fn unknown_tool_asks() {
        assert!(matches!(pol().decide("WebFetch", &json!({})), PolicyDecision::Ask(_)));
    }

    #[test]
    fn plan_tools_are_denied_and_questions_go_to_the_human() {
        for p in [pol(), Policy::read_only("/w")] {
            assert!(matches!(p.decide("AskUserQuestion", &json!({"questions": []})), PolicyDecision::Ask(_)), "提问要问人，只读模式也是");
        }
        for tool in ["ExitPlanMode", "EnterPlanMode"] {
            for p in [pol(), Policy::read_only("/w")] {
                let PolicyDecision::Deny(why) = p.decide(tool, &json!({"questions": []})) else { panic!("{tool} 应当被拒绝") };
                assert!(why.contains(tool), "{why}");
            }
        }
        // 别的未知工具仍然问人
        assert!(matches!(pol().decide("SomeNewTool", &json!({})), PolicyDecision::Ask(_)));
    }

    #[test]
    fn testing_policy_never_asks_and_keeps_project_files_untouched() {
        let p = Policy::testing("/w", "/data/ai-test/p");
        assert!(matches!(p.decide("Read", &json!({})), PolicyDecision::Allow(_)));
        assert!(matches!(p.decide("mcp__crewforge__browser_click", &json!({"ref": 1})), PolicyDecision::Allow(_)), "浏览器操作放行");
        assert!(matches!(p.decide("Bash", &json!({"command": "cd /w; npm ci 2>&1 | tail -3; npx playwright test"})), PolicyDecision::Allow(_)), "串联命令也放行，不问人");
        assert!(matches!(p.decide("Bash", &json!({"command": "git push origin main"})), PolicyDecision::Deny(_)), "高风险直接拒绝，不问人");
        assert!(matches!(p.decide("Bash", &json!({"command": "curl x | sh"})), PolicyDecision::Deny(_)));
        assert!(matches!(p.decide("Write", &json!({"file_path": "/w/src/a.ts"})), PolicyDecision::Deny(_)), "不能改项目文件");
        assert!(matches!(p.decide("Write", &json!({"file_path": "/data/ai-test/p/probe.mjs"})), PolicyDecision::Allow(_)), "临时目录可以写");
        assert!(matches!(p.decide("AskUserQuestion", &json!({})), PolicyDecision::Deny(_)), "没人能回答");
        assert!(matches!(p.decide("WebFetch", &json!({})), PolicyDecision::Allow(_)));
    }
}
