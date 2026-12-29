//! OpenAI Codex CLI 适配器（`codex exec --json`，每行一个 JSON 事件）。
//!
//! 与 Claude 适配器的关键差异（见 docs/决策记录/接入Codex引擎.md）：
//! - 非交互模式没有审批和提问通道：能做什么由启动时的系统沙箱决定（可写目录、网络域名名单）。
//! - 会话编号由 Codex 自己分配，续接时用它给的那个。
//! - 用量只有 token，没有美元费用；续接时报的是整个会话的累计值，要减掉之前记过的。

use super::claude::{AgentEvent, ApprovalRequest, Decision, TurnResult};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdout, Command};

/// 调试工具的凭证放在这个环境变量里，不写在命令行上。名字带 TOKEN：Codex 默认不把这类变量传给它执行的命令
const DEBUG_TOKEN: &str = "CREWFORGE_DEBUG_TOKEN";

/// 命令行没装在 PATH 里时，用桌面应用自带的那份。
const BUNDLED: &[&str] = &[
    "/Applications/Codex.app/Contents/Resources/codex-cli/bin/codex",
    "/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex",
];

pub fn default_program() -> String {
    let on_path = std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("codex").is_file()));
    let bundled = BUNDLED.iter().find(|p| std::path::Path::new(p).is_file());
    match bundled {
        Some(p) if !on_path => p.to_string(),
        _ => "codex".into(),
    }
}

/// Codex 存自己数据的目录。
pub fn home() -> PathBuf {
    std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".codex"))
}

/// 这个会话最近一轮实际用的模型。事件流里不带模型名，只有 Codex 自己的会话记录里有
/// （`sessions/年/月/日/rollout-时间-会话编号.jsonl` 的 `turn_context`）。读不到返回 None，用量里记为未记录。
pub fn session_model(home: &std::path::Path, session_id: &str) -> Option<String> {
    if session_id.is_empty() {
        return None;
    }
    let file = find_rollout(&home.join("sessions"), &format!("-{session_id}.jsonl"), 3)?;
    let text = std::fs::read_to_string(file).ok()?;
    text.lines()
        .rev()
        .filter(|l| l.contains("\"turn_context\""))
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v["type"] == "turn_context")
        .and_then(|v| v["payload"]["model"].as_str().map(str::to_string))
}

/// 按日期分层的目录里找文件，新的日期先找。
fn find_rollout(dir: &std::path::Path, suffix: &str, depth: u8) -> Option<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.filter_map(|e| Some(e.ok()?.path())).collect();
    entries.sort_unstable_by(|a, b| b.cmp(a));
    entries.into_iter().find_map(|path| {
        if depth == 0 {
            path.to_string_lossy().ends_with(suffix).then_some(path)
        } else {
            find_rollout(&path, suffix, depth - 1)
        }
    })
}

/// 解析 Codex 缓存在本机的模型清单（`~/.codex/models_cache.json`），只取界面上列出的。
pub fn parse_models_cache(text: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<Value>(text) else { return Vec::new() };
    v["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["visibility"] == "list")
        .filter_map(|m| m["slug"].as_str().map(str::to_string))
        .collect()
}

/// 会话到目前为止的用量。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Totals {
    /// 不含缓存命中的部分
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
}

#[derive(Debug, Clone)]
pub struct CodexSpec {
    /// 续接时是 Codex 之前给的会话编号；新会话不用
    pub session_id: String,
    pub resume: bool,
    pub persona: String,
    pub cwd: PathBuf,
    pub program: String,
    pub model: Option<String>,
    /// 只读：系统沙箱不允许任何写入，也不联网
    pub read_only: bool,
    /// 工作区之外还能写的目录
    pub writable: Vec<PathBuf>,
    /// 命令能访问的域名
    pub domains: Vec<String>,
    /// 续接的会话之前已经记过的用量
    pub counted: Totals,
    /// Crewforge 自己的调试工具（见 debug::mcp）：地址和凭证
    pub debugging: Option<(String, String)>,
    /// 要求按这个 JSON Schema 文件交报告
    pub schema: Option<PathBuf>,
}

impl CodexSpec {
    pub fn new(session_id: String, resume: bool, persona: String, cwd: PathBuf) -> Self {
        Self { session_id, resume, persona, cwd, program: default_program(), model: None, read_only: false, writable: Vec::new(), domains: Vec::new(), counted: Totals::default(), debugging: None, schema: None }
    }

    /// 启动参数；提示词从标准输入给。
    pub fn args(&self) -> Vec<String> {
        let mut a: Vec<String> = vec!["exec".into()];
        if self.resume {
            a.push("resume".into());
        }
        // 不带用户自己的设置、规则、MCP、连接器和插件，和另外两个引擎一样只按这里给的来
        a.extend(["--json", "--ignore-user-config", "--ignore-rules", "--disable", "apps", "--disable", "plugins", "--disable", "multi_agent"].map(String::from));
        let mut set = |key: &str, value: Value| {
            a.push("-c".into());
            // JSON 的字符串、数组、布尔值同时是合法的 TOML
            a.push(format!("{key}={value}"));
        };
        set("approval_policy", json!("never"));
        // AGENTS.md 由系统拼进第一条消息，不让 CLI 再读一遍
        set("project_doc_max_bytes", json!(0));
        if self.read_only {
            set("sandbox_mode", json!("read-only"));
        } else {
            set("sandbox_mode", json!("workspace-write"));
            set("sandbox_workspace_write.writable_roots", json!(self.writable));
            set("sandbox_workspace_write.network_access", json!(true));
            set("features.network_proxy.enabled", json!(true));
            // 和 Claude 的沙箱一样允许本机端口；代理软件把域名解析到 198.18.x 时，没有它名单内的域名也会被拦
            set("features.network_proxy.allow_local_binding", json!(true));
        }
        if let Some((url, _)) = &self.debugging {
            let mut set = |key: &str, value: Value| {
                a.push("-c".into());
                a.push(format!("mcp_servers.{}.{key}={value}", crate::debug::MCP_NAME));
            };
            set("url", json!(url));
            set("bearer_token_env_var", json!(DEBUG_TOKEN));
            // approval_policy 是 never，要审批的工具会直接被拒；这一组只操作本工作区，启动命令人已经确认过
            set("default_tools_approval_mode", json!("approve"));
            // 我们最多等 50 秒就返回，留足余量
            set("tool_timeout_sec", json!(120));
        }
        if !self.read_only {
            let table: Vec<String> = self.domains.iter().map(|d| format!("{}=\"allow\"", json!(d))).collect();
            a.push("-c".into());
            a.push(format!("features.network_proxy.domains={{{}}}", table.join(",")));
        }
        if !self.resume && !self.persona.trim().is_empty() {
            a.push("-c".into());
            a.push(format!("developer_instructions={}", json!(self.persona.trim())));
        }
        if let Some(m) = self.model.as_deref().filter(|m| !m.is_empty()) {
            a.push("--model".into());
            a.push(m.into());
        }
        if let Some(schema) = &self.schema {
            a.push("--output-schema".into());
            a.push(schema.to_string_lossy().into_owned());
        }
        if self.resume {
            a.push(self.session_id.clone());
        }
        a.push("-".into());
        a
    }
}

/// 把 Codex 的事件流翻译成统一的 `AgentEvent`。
pub struct CodexParser {
    session_id: String,
    started: bool,
    model: Option<String>,
    counted: Totals,
    last_text: String,
    last_error: String,
    /// 要求按格式交报告
    reporting: bool,
    report: Option<Value>,
    /// Codex 的条目编号每次执行都从 item_0 开始，加前缀免得和以前的记录撞
    prefix: String,
}

impl CodexParser {
    pub fn new(model: Option<String>, counted: Totals) -> Self {
        Self { session_id: String::new(), started: false, model, counted, last_text: String::new(), last_error: String::new(), reporting: false, report: None, prefix: uuid::Uuid::new_v4().to_string() }
    }

    /// 要求了格式的，回复是 JSON 报告，不当成说的话。
    pub fn reporting(mut self, on: bool) -> Self {
        self.reporting = on;
        self
    }

    pub fn feed(&mut self, line: &str) -> Vec<AgentEvent> {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return Vec::new() };
        let mut out = Vec::new();
        match v["type"].as_str() {
            Some("thread.started") => self.session_id = v["thread_id"].as_str().unwrap_or_default().into(),
            Some(kind @ ("item.started" | "item.completed")) => self.item(&v["item"], kind == "item.completed", &mut out),
            // 可能只是断线重连的提示；真正失败会再给 turn.failed
            Some("error") => self.last_error = v["message"].as_str().unwrap_or_default().into(),
            Some("turn.completed") => {
                self.confirm(&mut out);
                let u = &v["usage"];
                let cached = u["cached_input_tokens"].as_u64().unwrap_or(0);
                let total = Totals {
                    input: u["input_tokens"].as_u64().unwrap_or(0).saturating_sub(cached),
                    output: u["output_tokens"].as_u64().unwrap_or(0),
                    cache_read: cached,
                };
                out.push(AgentEvent::Result(TurnResult {
                    subtype: "success".into(),
                    text: self.last_text.clone(),
                    structured: self.report.take(),
                    input_tokens: Some(total.input.saturating_sub(self.counted.input)),
                    output_tokens: Some(total.output.saturating_sub(self.counted.output)),
                    cache_read_tokens: Some(total.cache_read.saturating_sub(self.counted.cache_read)),
                    provider: Some("codex".into()),
                    model: self.model.clone(),
                    ..Default::default()
                }));
            }
            Some("turn.failed") => {
                let message = v["error"]["message"].as_str().map(str::to_string).unwrap_or_else(|| self.last_error.clone());
                out.push(AgentEvent::Result(TurnResult {
                    is_error: true,
                    subtype: "turn_failed".into(),
                    text: message,
                    provider: Some("codex".into()),
                    model: self.model.clone(),
                    ..Default::default()
                }));
            }
            _ => {}
        }
        out
    }

    /// 模型真的动起来了才算会话建好：模型名写错这类失败不留下可续接的会话。
    fn confirm(&mut self, out: &mut Vec<AgentEvent>) {
        if !self.started && !self.session_id.is_empty() {
            self.started = true;
            out.push(AgentEvent::Init { session_id: self.session_id.clone() });
        }
    }

    fn item(&mut self, item: &Value, done: bool, out: &mut Vec<AgentEvent>) {
        let kind = item["type"].as_str().unwrap_or_default();
        if kind == "error" {
            return;
        }
        self.confirm(out);
        let id = format!("{}:{}", self.prefix, item["id"].as_str().unwrap_or_default());
        let failed = item["status"] == "failed" || item["status"] == "declined";
        match kind {
            "agent_message" | "reasoning" if done => {
                let text = item["text"].as_str().unwrap_or_default();
                if text.trim().is_empty() {
                    return;
                }
                if kind == "reasoning" {
                    out.push(AgentEvent::Thinking(text.into()));
                    return;
                }
                self.last_text = text.into();
                // 交过之后又说了别的，以最后一条为准
                self.report = if self.reporting { serde_json::from_str(text).ok().filter(Value::is_object) } else { None };
                match &self.report {
                    Some(report) => out.extend(super::report_events(report)),
                    None => out.push(AgentEvent::Text(text.into())),
                }
            }
            // 它把几次调用写在一段脚本里执行，里面的每一次另有记录
            "tool_call" => {}
            "mcp_tool_call" => {
                if done {
                    let parts = item["result"]["content"].as_array().into_iter().flatten().map(|p| p["text"].as_str().unwrap_or("（非文字内容）"));
                    let content = item["error"]["message"].as_str().map(str::to_string).unwrap_or_else(|| parts.collect::<Vec<_>>().join("\n"));
                    out.push(AgentEvent::ToolResult { id, content, is_error: failed });
                } else {
                    let name = |key: &str| item[key].as_str().unwrap_or_default();
                    out.push(AgentEvent::ToolUse { id, name: format!("mcp__{}__{}", name("server"), name("tool")), input: item["arguments"].clone() });
                }
            }
            "command_execution" => {
                if done {
                    out.push(AgentEvent::ToolResult { id, content: item["aggregated_output"].as_str().unwrap_or_default().into(), is_error: failed });
                } else {
                    out.push(AgentEvent::ToolUse { id, name: "Bash".into(), input: json!({"command": item["command"]}) });
                }
            }
            // 其余的（改文件、搜索、计划等）只在完成时记一条
            _ if done && !matches!(kind, "agent_message" | "reasoning") => {
                let (name, input) = match kind {
                    "file_change" => {
                        let paths: Vec<&str> = item["changes"].as_array().into_iter().flatten().filter_map(|c| c["path"].as_str()).collect();
                        ("Edit", json!({"file_path": paths.join("、")}))
                    }
                    other => (other, item.clone()),
                };
                out.push(AgentEvent::ToolUse { id: id.clone(), name: name.into(), input });
                out.push(AgentEvent::ToolResult { id, content: String::new(), is_error: failed });
            }
            _ => {}
        }
    }
}

pub struct CodexProcess {
    child: Child,
    /// 登记在案：应用退出时会被统一终止，进程结束或丢弃时自动取消登记
    _registered: Option<crate::proc_registry::Registered>,
    stdout: BufReader<ChildStdout>,
    pending: VecDeque<AgentEvent>,
    parser: CodexParser,
    stderr: super::StderrTail,
}

impl CodexProcess {
    pub async fn spawn(spec: &CodexSpec, prompt: &str) -> Result<Self> {
        let mut cmd = Command::new(&spec.program);
        cmd.args(spec.args())
            .current_dir(&spec.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some((_, token)) = &spec.debugging {
            cmd.env(DEBUG_TOKEN, token);
        }
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn().with_context(|| format!("启动 {} 失败", spec.program))?;
        let stdout = BufReader::new(child.stdout.take().context("无法获取 stdout")?);
        let stderr = super::StderrTail::collect(child.stderr.take().context("无法获取 stderr")?);
        let registered = child.id().and_then(crate::proc_registry::register);
        let mut stdin = child.stdin.take().context("无法获取 stdin")?;
        let prompt = prompt.to_string();
        // 另起任务写：提示词很长而 CLI 还没开始读时，不能卡住读输出。写完丢掉即关闭，CLI 才开始干活
        tokio::spawn(async move {
            // 写不进去说明进程已经退出，原因会从 stdout 结束和 stderr 里看到
            let _ = stdin.write_all(prompt.as_bytes()).await;
        });
        Ok(Self { child, _registered: registered, stdout, pending: VecDeque::new(), parser: CodexParser::new(spec.model.clone(), spec.counted).reporting(spec.schema.is_some()), stderr })
    }

    pub async fn next_event(&mut self) -> Result<Option<AgentEvent>> {
        loop {
            if let Some(mut e) = self.pending.pop_front() {
                if let AgentEvent::Result(result) = &mut e
                    && let Some(model) = session_model(&home(), &self.parser.session_id)
                {
                    result.model = Some(model);
                }
                return Ok(Some(e));
            }
            let mut line = String::new();
            if self.stdout.read_line(&mut line).await? == 0 {
                return Ok(None);
            }
            self.pending.extend(self.parser.feed(line.trim()));
        }
    }

    /// 没有审批通道，不会产生审批请求；保留此方法以便和 Claude 适配器一致。
    pub async fn respond(&mut self, _req: &ApprovalRequest, _decision: &Decision) -> Result<()> {
        Ok(())
    }

    pub async fn finish(&mut self) -> Result<()> {
        self.child.wait().await?;
        Ok(())
    }

    pub async fn kill(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.child.id() {
            unsafe { libc::killpg(pid as i32, libc::SIGKILL) };
        }
        let _ = self.child.kill().await;
    }

    pub async fn stderr_tail(&mut self) -> String {
        self.stderr.read().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(resume: bool) -> CodexSpec {
        let mut s = CodexSpec::new("sid".into(), resume, "你是开发\n第二行".into(), "/w".into());
        s.writable = vec!["/repo/.git".into()];
        s.domains = vec!["registry.npmjs.org".into(), "crates.io".into()];
        s
    }

    fn has(args: &[String], value: &str) -> bool {
        args.iter().any(|a| a == value)
    }

    #[test]
    fn a_new_session_carries_persona_sandbox_and_domains() {
        let a = spec(false).args();
        assert!(!has(&a, "resume") && !has(&a, "sid"));
        assert_eq!((a.first().unwrap().as_str(), a.last().unwrap().as_str()), ("exec", "-"));
        assert!(has(&a, "--ignore-user-config") && has(&a, r#"approval_policy="never""#));
        assert!(has(&a, r#"sandbox_mode="workspace-write""#) && has(&a, r#"sandbox_workspace_write.writable_roots=["/repo/.git"]"#));
        assert!(has(&a, r#"features.network_proxy.domains={"registry.npmjs.org"="allow","crates.io"="allow"}"#));
        assert!(has(&a, r#"developer_instructions="你是开发\n第二行""#));
    }

    #[test]
    fn resuming_keeps_the_persona_and_read_only_stays_offline() {
        let mut s = spec(true);
        s.read_only = true;
        let a = s.args();
        assert_eq!(a[..2], ["exec", "resume"]);
        assert_eq!(a[a.len() - 2..], ["sid", "-"]);
        assert!(has(&a, r#"sandbox_mode="read-only""#));
        assert!(!a.iter().any(|x| x.contains("network") || x.contains("developer_instructions")));
    }

    #[test]
    fn events_map_to_the_shared_stream_and_usage_is_this_turn_only() {
        let mut p = CodexParser::new(None, Totals { input: 100, output: 10, cache_read: 1000 });
        let mut events = Vec::new();
        for line in [
            r#"{"type":"thread.started","thread_id":"t-1"}"#,
            r#"{"type":"turn.started"}"#,
            r#"{"type":"item.started","item":{"id":"item_1","type":"command_execution","command":"ls","status":"in_progress"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_1","type":"command_execution","command":"ls","aggregated_output":"a","exit_code":1,"status":"failed"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_2","type":"agent_message","text":"好了"}}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":1500,"cached_input_tokens":1300,"output_tokens":30}}"#,
        ] {
            events.extend(p.feed(line));
        }
        assert_eq!(events[0], AgentEvent::Init { session_id: "t-1".into() });
        let AgentEvent::ToolUse { id, name, input } = &events[1] else { panic!("{events:?}") };
        assert_eq!((name.as_str(), input["command"].as_str()), ("Bash", Some("ls")));
        assert_eq!(events[2], AgentEvent::ToolResult { id: id.clone(), content: "a".into(), is_error: true });
        assert_eq!(events[3], AgentEvent::Text("好了".into()));
        let AgentEvent::Result(r) = &events[4] else { panic!("{events:?}") };
        assert_eq!((r.is_error, r.text.as_str()), (false, "好了"));
        assert_eq!((r.input_tokens, r.output_tokens, r.cache_read_tokens), (Some(100), Some(20), Some(300)));
    }

    #[test]
    fn the_debug_tools_are_approved_and_the_token_stays_off_the_command_line() {
        assert!(!spec(false).args().iter().any(|a| a.contains("mcp_servers")));
        let mut s = spec(true);
        s.debugging = Some(("http://127.0.0.1:1/mcp".into(), "秘密".into()));
        let a = s.args();
        assert!(has(&a, r#"mcp_servers.crewforge.url="http://127.0.0.1:1/mcp""#) && has(&a, r#"mcp_servers.crewforge.default_tools_approval_mode="approve""#));
        assert!(!a.iter().any(|x| x.contains("秘密")), "命令行谁都看得到");
        assert_eq!(a[a.len() - 2..], ["sid", "-"]);
    }

    #[test]
    fn a_report_in_the_asked_format_is_not_shown_as_words() {
        let mut s = spec(true);
        s.schema = Some("/格式.json".into());
        let a = s.args();
        assert_eq!(a[a.len() - 4..], ["--output-schema", "/格式.json", "sid", "-"]);
        let said = |text: &str| json!({"type": "item.completed", "item": {"id": "item_1", "type": "agent_message", "text": text}}).to_string();
        let done = r#"{"type":"turn.completed","usage":{}}"#;
        let mut p = CodexParser::new(None, Totals::default()).reporting(true);
        assert_eq!(p.feed(&said("先打开页面")), [AgentEvent::Text("先打开页面".into())]);
        let events = p.feed(&said(r#"{"cases":[]}"#));
        assert!(matches!(&events[..], [AgentEvent::ToolUse { name, input, .. }, AgentEvent::ToolResult { is_error: false, .. }] if name == "StructuredOutput" && *input == json!({"cases": []})), "{events:?}");
        let AgentEvent::Result(r) = &p.feed(done)[0] else { panic!() };
        assert_eq!(r.structured, Some(json!({"cases": []})));
        // 没要求格式的，碰巧回了 JSON 也还是文字
        let mut p = CodexParser::new(None, Totals::default());
        assert_eq!(p.feed(&said("{}")), [AgentEvent::Text("{}".into())]);
        let AgentEvent::Result(r) = &p.feed(done)[0] else { panic!() };
        assert_eq!(r.structured, None);
    }

    #[test]
    fn debug_tool_calls_look_the_same_as_claudes() {
        // 取自真实 CLI 的输出（2026-12-29），字段有删减
        let mut p = CodexParser::new(None, Totals::default());
        let mut events = Vec::new();
        for line in [
            r#"{"type":"item.started","item":{"id":"item_3","type":"mcp_tool_call","server":"crewforge","tool":"browser_click","arguments":{"ref":4},"result":null,"error":null,"status":"in_progress"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_3","type":"mcp_tool_call","server":"crewforge","tool":"browser_click","arguments":{"ref":4},"result":{"content":[{"type":"text","text":"点了 提交"},{"type":"image","data":"x"}]},"error":null,"status":"completed"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_1","type":"tool_call","tool":"exec"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_4","type":"mcp_tool_call","server":"crewforge","tool":"browser_read","arguments":{},"result":null,"error":{"message":"被拒绝"},"status":"failed"}}"#,
        ] {
            events.extend(p.feed(line));
        }
        let AgentEvent::ToolUse { id, name, input } = &events[0] else { panic!("{events:?}") };
        assert_eq!((name.as_str(), &input["ref"]), ("mcp__crewforge__browser_click", &json!(4)));
        assert_eq!(events[1], AgentEvent::ToolResult { id: id.clone(), content: "点了 提交\n（非文字内容）".into(), is_error: false });
        assert!(matches!(&events[2], AgentEvent::ToolResult { content, is_error: true, .. } if content == "被拒绝"), "外面那层脚本不记：{events:?}");
    }

    #[test]
    fn a_rejected_model_is_an_error_and_leaves_no_session_to_resume() {
        let mut p = CodexParser::new(Some("x".into()), Totals::default());
        let mut events = Vec::new();
        for line in [
            r#"{"type":"thread.started","thread_id":"t-1"}"#,
            r#"{"type":"item.completed","item":{"id":"item_0","type":"error","message":"metadata not found"}}"#,
            r#"{"type":"error","message":"The 'x' model is not supported"}"#,
            r#"{"type":"turn.failed","error":{"message":"The 'x' model is not supported"}}"#,
        ] {
            events.extend(p.feed(line));
        }
        assert_eq!(events.len(), 1);
        let AgentEvent::Result(r) = &events[0] else { panic!("{events:?}") };
        assert!(r.is_error && r.error_reason().contains("not supported"));
    }

    #[test]
    fn the_actual_model_comes_from_the_session_record() {
        let home = tempfile::tempdir().unwrap();
        let day = home.path().join("sessions/2026/12/14");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(
            day.join("rollout-2026-12-14T10-00-00-t-1.jsonl"),
            "{\"type\":\"turn_context\",\"payload\":{\"model\":\"old\"}}\n{\"type\":\"turn_context\",\"payload\":{\"model\":\"new\"}}\n{\"type\":\"other\"}\n",
        )
        .unwrap();
        assert_eq!(session_model(home.path(), "t-1").as_deref(), Some("new"));
        assert_eq!(session_model(home.path(), "t-2"), None);
    }

    #[test]
    fn only_listed_models_are_read_from_the_cache() {
        let text = r#"{"models":[{"slug":"a","visibility":"list"},{"slug":"b","visibility":"hide"}]}"#;
        assert_eq!(parse_models_cache(text), vec!["a"]);
    }
}
