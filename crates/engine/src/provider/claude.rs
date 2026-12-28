//! Claude Code CLI 适配器：以 stream-json 双向协议驱动，不使用 PTY。
//!
//! 约定（已在 Claude Code 2.1.x 上实测）：
//! - `--input-format stream-json --output-format stream-json --verbose`
//! - `--permission-prompt-tool stdio`：权限请求以 `control_request` 出现在 stdout，
//!   宿主通过 stdin 回复 `control_response`
//! - 隔离用户的全局配置：`--setting-sources ""`（不加载任何设置来源，因此没有 hooks、
//!   用户安装的插件、CLAUDE.md）+ `--disable-slash-commands` + `--strict-mcp-config`。
//!   不用 `--safe-mode`：实测它会把 `--mcp-config` 一起关掉，而`--strict-mcp-config` 需要它配合。
//!   登录（keychain）不受影响。
//! - 宿主必须一直持有 stdin，直到本轮结束，否则正在等待的工具调用会失败

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

#[derive(Debug, Clone)]
pub struct ClaudeSpec {
    pub session_id: String,
    /// true：`--resume` 恢复已有会话；false：`--session-id` 创建新会话
    pub resume: bool,
    /// 角色说明，通过 `--append-system-prompt` 注入
    pub persona: String,
    pub cwd: PathBuf,
    /// 可执行文件，默认 `claude`
    pub program: String,
    /// 指定模型（--model）；None 用 CLI 默认
    pub model: Option<String>,
    /// 命令沙箱（macOS Seatbelt，由 CLI 自带）：沙箱内的命令不再逐条审批，
    /// 工作区之外的写入由系统拦截。值为除工作区外额外可写的目录（如 git 公共目录、包缓存）。
    pub sandbox: Option<Vec<PathBuf>>,
    /// 沙箱里额外允许访问的域名（用户在全局设置里加的）
    pub extra_domains: Vec<String>,
    /// 这一次要带上的 MCP 服务（`--mcp-config` 的 JSON）；None 时传空配置，屏蔽用户自己的 MCP
    pub mcp_config: Option<String>,
    /// 权限模式（`--permission-mode`），默认 `default`。让 AI 测试用 `auto`：由 CLI 自带的检查判断操作安不安全，
    /// 拿不准的照样经 `--permission-prompt-tool` 问宿主
    pub permission_mode: String,
    /// 打开 Claude in Chrome（`--chrome`）：用用户开着的 Chrome 和它的插件操作浏览器，在自己的标签页里干活、不抢焦点。
    /// 集成测试用（docs/决策记录/集成测试用Chrome插件操作浏览器.md）；带 `--strict-mcp-config` 时照样可用
    pub chrome: bool,
    /// 最后要交的报告的格式（`--json-schema`）：CLI 保证交上来的合格式，不合的让模型重交；None 是普通回复
    pub schema: Option<String>,
    /// 续接的会话之前已经记过的累计费用和按模型用量
    pub counted: SessionTotal,
}

impl ClaudeSpec {
    pub fn new(session_id: String, resume: bool, persona: String, cwd: PathBuf) -> Self {
        Self { session_id, resume, persona, cwd, program: "claude".into(), model: None, sandbox: None, extra_domains: Vec::new(), mcp_config: None, permission_mode: "default".into(), chrome: false, schema: None, counted: SessionTotal::default() }
    }

    pub fn args(&self) -> Vec<String> {
        let mut a: Vec<String> = [
            "-p",
            "--setting-sources", "",
            "--disable-slash-commands",
            "--strict-mcp-config",
            "--input-format", "stream-json",
            "--output-format", "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--permission-prompt-tool", "stdio",
        ]
        .map(String::from)
        .into();
        a.push("--permission-mode".into());
        a.push(self.permission_mode.clone());
        // 只用这里给的 MCP 配置（默认空的）并配合 --strict-mcp-config：屏蔽用户自己的 MCP 服务器
        a.push("--mcp-config".into());
        a.push(self.mcp_config.clone().unwrap_or_else(|| r#"{"mcpServers":{}}"#.into()));
        if self.chrome {
            a.push("--chrome".into());
        }
        if let Some(schema) = &self.schema {
            a.push("--json-schema".into());
            a.push(schema.clone());
        }
        if let Some(m) = self.model.as_deref().filter(|m| !m.is_empty()) {
            a.push("--model".into());
            a.push(m.into());
        }
        if let Some(extra) = &self.sandbox {
            a.push("--settings".into());
            a.push(sandbox_settings(extra, &self.extra_domains));
        }
        a.push(if self.resume { "--resume" } else { "--session-id" }.into());
        a.push(self.session_id.clone());
        if !self.persona.is_empty() {
            a.push("--append-system-prompt".into());
            a.push(self.persona.clone());
        }
        a
    }
}

/// 沙箱里除工作区外还需要可写的目录：worktree 的 git 公共目录（提交要写那里）与常见包缓存。
pub fn sandbox_writable_dirs(workdir: &std::path::Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(o) = std::process::Command::new("git")
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .current_dir(workdir)
        .output()
    {
        let d = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if o.status.success() && !d.is_empty() {
            v.push(PathBuf::from(d));
        }
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for sub in [".cargo", ".npm", ".cache", ".rustup", "Library/Caches", "go"] {
            v.push(home.join(sub));
        }
    }
    v
}


pub fn sandbox_settings(extra_write: &[PathBuf], extra_domains: &[String]) -> String {
    let domains: Vec<&str> = crate::sandbox::BUILTIN_DOMAINS.iter().copied().chain(extra_domains.iter().map(String::as_str)).collect();
    let allow: Vec<String> = extra_write.iter().map(|p| p.to_string_lossy().to_string()).collect();
    json!({"sandbox": {
        "enabled": true,
        "autoAllowBashIfSandboxed": true,
        "allowUnsandboxedCommands": false,
        "filesystem": {"allowWrite": allow},
        "network": {"allowedDomains": domains, "allowLocalBinding": true},
    }}).to_string()
}

#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalRequest {
    pub request_id: String,
    pub tool_name: String,
    pub tool_use_id: String,
    pub input: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Allow,
    /// 允许，并用这份输入替换原来的（AskUserQuestion 把人选的答案放在里面带回去）
    AllowWith(Value),
    Deny(String),
}

impl Decision {
    pub fn is_allow(&self) -> bool {
        !matches!(self, Decision::Deny(_))
    }
}

/// 回给 CLI 的权限应答。
fn permission_body(req: &ApprovalRequest, decision: &Decision) -> Value {
    match decision {
        Decision::Allow => json!({"behavior": "allow", "updatedInput": req.input}),
        Decision::AllowWith(input) => json!({"behavior": "allow", "updatedInput": input}),
        Decision::Deny(msg) => json!({"behavior": "deny", "message": msg}),
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TurnResult {
    pub is_error: bool,
    pub subtype: String,
    pub text: String,
    /// 按 `ClaudeSpec::schema` 交的报告
    pub structured: Option<Value>,
    pub cost_usd: Option<f64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_creation_tokens: Option<u64>,
    /// 按模型拆分的用量（CLI 的 modelUsage）；没有则为空
    pub models: Vec<ModelUse>,
    /// 会话到目前为止的累计值（只有 Claude 给），下次续接时要减掉它
    pub session_total: Option<SessionTotal>,
    /// 首个内容帧的耗时（毫秒）
    pub ttft_ms: Option<u64>,
    /// 执行引擎（claude / copilot / codex / antigravity）、实际使用的模型；Copilot 按“高级请求”和 AIU 计量，没有 token 与美元费用
    pub provider: Option<String>,
    pub model: Option<String>,
    pub premium_requests: Option<f64>,
    pub nano_aiu: Option<u64>,
}

impl TurnResult {
    /// CLI 给的费用和按模型用量是会话累计值，减去之前记过的，只留本次的。
    fn keep_this_turn(&mut self, counted: &SessionTotal) {
        if let Some(total) = &self.session_total {
            let own = [self.input_tokens, self.output_tokens, self.cache_read_tokens, self.cache_creation_tokens].map(|n| n.unwrap_or(0));
            let turn = total.since(counted, own);
            self.cost_usd = Some(turn.cost_usd);
            self.models = turn.models;
        }
    }

    /// 出错时给人看的原因：登录失效直接说怎么办；其余用 CLI 给的结果文字（第一行），没有文字才用 subtype。
    /// CLI 登录失效时 subtype 仍是 success，只看 subtype 会显示成“以错误结束（success）”。
    pub fn error_reason(&self) -> String {
        let text = self.text.trim();
        if is_auth_failure(text) {
            let (name, login) = match self.provider.as_deref() {
                Some("codex") => ("Codex", "codex login"),
                Some("copilot") => ("Copilot", "copilot login"),
                Some("antigravity") => ("Antigravity", "agy login"),
                _ => ("Claude", "claude auth login"),
            };
            return format!("{name} 命令行的登录已失效，在终端运行 {login} 重新登录后再继续。CLI 原话：{}", first_line(text));
        }
        if !text.is_empty() {
            return first_line(text);
        }
        if self.subtype.is_empty() { "没有给出原因".into() } else { self.subtype.clone() }
    }
}

/// CLI 报的登录失败（令牌过期、不能续期、没登录、密钥无效）。
fn is_auth_failure(text: &str) -> bool {
    const PATTERNS: &[&str] = &["failed to authenticate", "authentication_error", "oauth token has expired", "invalid api key", "please run /login", "not logged in", "claude auth login", "401 unauthorized", "authentication required"];
    let t = text.to_lowercase();
    PATTERNS.iter().any(|p| t.contains(p))
}

fn first_line(text: &str) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    if line.chars().count() > 300 { format!("{}…", line.chars().take(300).collect::<String>()) } else { line.to_string() }
}

/// 一个模型在本轮里的用量与费用。
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct ModelUse {
    pub model: String,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_creation: u64,
    pub cost_usd: Option<f64>,
}

impl ModelUse {
    fn tokens(&self) -> [u64; 4] {
        [self.input, self.output, self.cache_read, self.cache_creation]
    }
}

/// 一个会话到某次执行为止的累计费用和按模型用量。
/// Claude CLI 的 `total_cost_usd` 和 `modelUsage` 续接时接着上次累加，`usage` 则只是本次的。
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct SessionTotal {
    pub cost_usd: f64,
    pub models: Vec<ModelUse>,
}

impl SessionTotal {
    /// 什么都没报（如登录失效）：不能当作会话累计值归零。
    pub fn is_empty(&self) -> bool {
        self.cost_usd == 0.0 && self.models.is_empty()
    }

    /// 比 `before` 多出来的部分。`own` 是 CLI 单独报的本次 token（输入、输出、缓存读、缓存写）。
    /// 累计值变小，或多出来的还不够本次自己用的，说明 CLI 从零重新累计了，全部算本次的。
    pub fn since(&self, before: &SessionTotal, own: [u64; 4]) -> SessionTotal {
        self.minus(before, own).unwrap_or_else(|| self.clone())
    }

    fn minus(&self, before: &SessionTotal, own: [u64; 4]) -> Option<SessionTotal> {
        // 留一点浮点误差
        if self.cost_usd < before.cost_usd - 1e-9 || before.models.iter().any(|b| !self.models.iter().any(|m| m.model == b.model)) {
            return None;
        }
        let mut sum = [0u64; 4];
        let mut models = Vec::new();
        for now in &self.models {
            let old = before.models.iter().find(|b| b.model == now.model).cloned().unwrap_or_default();
            let mut more = [0u64; 4];
            for (i, (n, o)) in now.tokens().into_iter().zip(old.tokens()).enumerate() {
                more[i] = n.checked_sub(o)?;
                sum[i] += more[i];
            }
            // 这次没用到的模型不列
            if more != [0; 4] {
                let [input, output, cache_read, cache_creation] = more;
                let cost_usd = now.cost_usd.map(|c| (c - old.cost_usd.unwrap_or(0.0)).max(0.0));
                models.push(ModelUse { model: now.model.clone(), input, output, cache_read, cache_creation, cost_usd });
            }
        }
        if !self.models.is_empty() && sum.iter().zip(own).any(|(s, o)| *s < o) {
            return None;
        }
        Some(SessionTotal { cost_usd: (self.cost_usd - before.cost_usd).max(0.0), models })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum AgentEvent {
    Init { session_id: String },
    Text(String),
    /// 正在生成的文字片段，只用于边生成边显示；完整内容随后以 Text 给出
    TextDelta(String),
    /// 一段思考（有内容才给出）
    Thinking(String),
    ThinkingDelta(String),
    ToolResult { id: String, content: String, is_error: bool },
    ToolUse { id: String, name: String, input: Value },
    Approval(ApprovalRequest),
    RateLimit {
        status: String,
        five_hour: Option<f64>,
        seven_day: Option<f64>,
        /// 窗口重置时间（Unix 秒）
        five_resets_at: Option<i64>,
        seven_resets_at: Option<i64>,
    },
    /// 一次模型调用时的上下文大小（输入 + 缓存读 + 缓存写，单位 token），用于判断会话是否过大
    Context(u64),
    Result(TurnResult),
}

/// 解析 CLI 输出的一行。无法识别的消息返回空，保证对协议新增字段向前兼容。
/// 解析一行输出。结果里的费用和按模型用量还是会话累计值，由 `ClaudeProcess` 换成本次的。
pub fn parse_line(line: &str) -> Vec<AgentEvent> {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return vec![] };
    match v["type"].as_str() {
        Some("system") if v["subtype"] == "init" => vec![AgentEvent::Init {
            session_id: v["session_id"].as_str().unwrap_or_default().to_string(),
        }],
        Some("assistant") => {
            let u = &v["message"]["usage"];
            let ctx = u["input_tokens"].as_u64().unwrap_or(0)
                + u["cache_read_input_tokens"].as_u64().unwrap_or(0)
                + u["cache_creation_input_tokens"].as_u64().unwrap_or(0);
            let mut out = if ctx > 0 { vec![AgentEvent::Context(ctx)] } else { vec![] };
            out.extend(v["message"]["content"]
            .as_array()
            .map(|blocks| {
                blocks
                    .iter()
                    .filter_map(|b| match b["type"].as_str() {
                        Some("text") => Some(AgentEvent::Text(b["text"].as_str()?.to_string())),
                        Some("thinking") => b["thinking"].as_str().filter(|t| !t.is_empty()).map(|t| AgentEvent::Thinking(t.to_string())),
                        Some("tool_use") => Some(AgentEvent::ToolUse {
                            id: b["id"].as_str()?.to_string(),
                            name: b["name"].as_str()?.to_string(),
                            input: b["input"].clone(),
                        }),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default());
            out
        }
        // 子代理的片段不显示
        Some("stream_event") if v["parent_tool_use_id"].is_null() => {
            let delta = &v["event"]["delta"];
            match delta["type"].as_str() {
                Some("text_delta") => delta["text"].as_str().map(|t| AgentEvent::TextDelta(t.to_string())).into_iter().collect(),
                Some("thinking_delta") => delta["thinking"].as_str().filter(|t| !t.is_empty()).map(|t| AgentEvent::ThinkingDelta(t.to_string())).into_iter().collect(),
                _ => vec![],
            }
        }
        Some("user") => v["message"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|b| b["type"] == "tool_result")
            .map(|b| {
                // 内容是字符串，或一组块；非文字的块只记个占位
                let content = match &b["content"] {
                    Value::String(text) => text.clone(),
                    Value::Array(parts) => parts.iter().map(|p| p["text"].as_str().map(str::to_string).unwrap_or_else(|| "（非文字内容）".into())).collect::<Vec<_>>().join("\n"),
                    _ => String::new(),
                };
                AgentEvent::ToolResult { id: b["tool_use_id"].as_str().unwrap_or_default().into(), content, is_error: b["is_error"].as_bool().unwrap_or(false) }
            })
            .collect(),
        Some("control_request") if v["request"]["subtype"] == "can_use_tool" => {
            let r = &v["request"];
            match (v["request_id"].as_str(), r["tool_name"].as_str()) {
                (Some(id), Some(tool)) => vec![AgentEvent::Approval(ApprovalRequest {
                    request_id: id.into(),
                    tool_name: tool.into(),
                    tool_use_id: r["tool_use_id"].as_str().unwrap_or_default().into(),
                    input: r["input"].clone(),
                })],
                _ => vec![],
            }
        }
        Some("rate_limit_event") => {
            let info = &v["rate_limit_info"];
            vec![AgentEvent::RateLimit {
                status: info["status"].as_str().unwrap_or("unknown").into(),
                five_hour: info["unifiedWindows"]["five_hour"]["utilization"].as_f64(),
                seven_day: info["unifiedWindows"]["seven_day"]["utilization"].as_f64(),
                five_resets_at: info["unifiedWindows"]["five_hour"]["resetsAt"].as_i64(),
                seven_resets_at: info["unifiedWindows"]["seven_day"]["resetsAt"].as_i64(),
            }]
        }
        Some("result") => {
            let u = &v["usage"];
            let models: Vec<ModelUse> = v["modelUsage"].as_object().map(|m| {
                m.iter().map(|(name, x)| ModelUse {
                    model: name.clone(),
                    input: x["inputTokens"].as_u64().unwrap_or(0),
                    output: x["outputTokens"].as_u64().unwrap_or(0),
                    cache_read: x["cacheReadInputTokens"].as_u64().unwrap_or(0),
                    cache_creation: x["cacheCreationInputTokens"].as_u64().unwrap_or(0),
                    cost_usd: x["costUSD"].as_f64(),
                }).collect()
            }).unwrap_or_default();
            vec![AgentEvent::Result(TurnResult {
                is_error: v["is_error"].as_bool().unwrap_or(false),
                subtype: v["subtype"].as_str().unwrap_or_default().into(),
                text: v["result"].as_str().unwrap_or_default().into(),
                structured: v.get("structured_output").filter(|s| !s.is_null()).cloned(),
                cost_usd: v["total_cost_usd"].as_f64(),
                input_tokens: u["input_tokens"].as_u64(),
                output_tokens: u["output_tokens"].as_u64(),
                cache_read_tokens: u["cache_read_input_tokens"].as_u64(),
                cache_creation_tokens: u["cache_creation_input_tokens"].as_u64(),
                session_total: v["total_cost_usd"].as_f64().map(|cost_usd| SessionTotal { cost_usd, models: models.clone() }),
                models,
                ttft_ms: v["ttft_ms"].as_u64(),
                provider: Some("claude".into()),
                ..Default::default()
            })]
        }
        _ => vec![],
    }
}

pub struct ClaudeProcess {
    child: Child,
    /// 登记在案：应用退出时会被统一终止，进程结束或丢弃时自动取消登记
    _registered: Option<crate::proc_registry::Registered>,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    pending: VecDeque<AgentEvent>,
    stderr: super::StderrTail,
    counted: SessionTotal,
}

impl ClaudeProcess {
    /// 启动进程并发送第一条用户消息。进程放入独立进程组，便于整体终止。
    pub async fn spawn(spec: &ClaudeSpec, prompt: &str) -> Result<Self> {
        let mut cmd = Command::new(&spec.program);
        cmd.args(spec.args())
            .current_dir(&spec.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn().with_context(|| format!("启动 {} 失败", spec.program))?;

        let stdin = child.stdin.take().context("无法获取 stdin")?;
        let stdout = BufReader::new(child.stdout.take().context("无法获取 stdout")?);
        let stderr = super::StderrTail::collect(child.stderr.take().context("无法获取 stderr")?);

        let registered = child.id().and_then(crate::proc_registry::register);
        let mut p = Self { child, _registered: registered, stdin: Some(stdin), stdout, pending: VecDeque::new(), stderr, counted: spec.counted.clone() };
        p.write_json(&json!({"type": "user", "message": {"role": "user", "content": prompt}}))
            .await?;
        Ok(p)
    }

    async fn write_json(&mut self, v: &Value) -> Result<()> {
        let stdin = self.stdin.as_mut().context("stdin 已关闭")?;
        stdin.write_all(format!("{v}\n").as_bytes()).await?;
        stdin.flush().await?;
        Ok(())
    }

    /// 读取下一个事件；进程输出结束返回 `None`。
    pub async fn next_event(&mut self) -> Result<Option<AgentEvent>> {
        loop {
            if let Some(e) = self.pending.pop_front() {
                return Ok(Some(e));
            }
            let mut line = String::new();
            if self.stdout.read_line(&mut line).await? == 0 {
                return Ok(None);
            }
            let mut events = parse_line(line.trim());
            for event in &mut events {
                if let AgentEvent::Result(result) = event {
                    result.keep_this_turn(&self.counted);
                }
            }
            self.pending.extend(events);
        }
    }

    pub async fn respond(&mut self, req: &ApprovalRequest, decision: &Decision) -> Result<()> {
        let body = permission_body(req, decision);
        self.write_json(&json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": req.request_id, "response": body}
        }))
        .await
    }

    /// 正常结束：关闭 stdin 并等待进程退出。
    pub async fn finish(&mut self) -> Result<()> {
        self.stdin.take();
        self.child.wait().await?;
        Ok(())
    }

    /// 异常终止：杀死整个进程组。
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

/// 检查 `claude` 是否可用，返回版本号。
pub async fn detect(program: &str) -> Result<String> {
    let out = Command::new(program).arg("--version").output().await;
    match out {
        Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).trim().to_string()),
        Ok(o) => bail!("{program} --version 失败: {}", String::from_utf8_lossy(&o.stderr)),
        Err(e) => bail!("未找到 {program}: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn total(cost_usd: f64, models: &[(&str, [u64; 4], f64)]) -> SessionTotal {
        let models = models
            .iter()
            .map(|(model, [input, output, cache_read, cache_creation], cost)| ModelUse {
                model: model.to_string(), input: *input, output: *output, cache_read: *cache_read, cache_creation: *cache_creation, cost_usd: Some(*cost),
            })
            .collect();
        SessionTotal { cost_usd, models }
    }

    #[test]
    fn a_resumed_session_counts_only_what_this_turn_added() {
        let before = total(1.25, &[("haiku", [100, 5, 0, 0], 0.25), ("sonnet", [10, 20, 300, 40], 1.0)]);
        let now = total(1.75, &[("haiku", [100, 5, 0, 0], 0.25), ("sonnet", [12, 27, 400, 45], 1.5)]);
        assert_eq!(now.since(&before, [2, 7, 100, 5]), total(0.5, &[("sonnet", [2, 7, 100, 5], 0.5)]), "这次没用到的模型不列");
        assert_eq!(now.since(&SessionTotal::default(), [12, 27, 400, 45]), now, "新会话全是本次的");
        assert_eq!(before.since(&before, [0; 4]), total(0.0, &[]), "什么都没花");
    }

    #[test]
    fn a_restarted_total_counts_in_full() {
        let before = total(1.0, &[("sonnet", [10, 20, 300, 40], 1.0)]);
        let smaller = total(0.2, &[("sonnet", [2, 7, 100, 5], 0.2)]);
        assert_eq!(smaller.since(&before, [2, 7, 100, 5]), smaller);
        // 从零重新累计，但这次花得比之前累计的还多：差值不够本次自己用的
        let bigger = total(1.5, &[("sonnet", [15, 30, 400, 60], 1.5)]);
        assert_eq!(bigger.since(&before, [15, 30, 400, 60]), bigger);
        let other_model = total(1.5, &[("opus", [15, 30, 400, 60], 1.5)]);
        assert_eq!(other_model.since(&before, [15, 30, 400, 60]), other_model);
    }

    #[test]
    fn model_is_passed_only_when_set() {
        let mut s = ClaudeSpec::new("sid".into(), false, String::new(), ".".into());
        assert!(!s.args().contains(&"--model".to_string()));
        s.model = Some("sonnet".into());
        let a = s.args();
        assert!(a.windows(2).any(|w| w == ["--model", "sonnet"]));
    }

    #[test]
    fn sandbox_adds_settings() {
        let mut s = ClaudeSpec::new("sid".into(), false, String::new(), ".".into());
        assert!(!s.args().contains(&"--settings".to_string()));
        s.sandbox = Some(vec!["/repo/.git".into()]);
        let a = s.args();
        let i = a.iter().position(|x| x == "--settings").unwrap();
        let v: serde_json::Value = serde_json::from_str(&a[i + 1]).unwrap();
        assert_eq!(v["sandbox"]["enabled"], true);
        assert_eq!(v["sandbox"]["filesystem"]["allowWrite"][0], "/repo/.git");
    }

    #[test]
    fn args_new_vs_resume() {
        let s = ClaudeSpec::new("sid".into(), false, "你是 Alice".into(), ".".into());
        let a = s.args();
        assert!(a.windows(2).any(|w| w == ["--session-id", "sid"]));
        assert!(!a.contains(&"--safe-mode".to_string()), "--safe-mode 会关掉 MCP");
        assert!(a.windows(2).any(|w| w == ["--setting-sources", ""]), "空的设置来源");
        assert!(a.contains(&"--strict-mcp-config".to_string()) && a.contains(&"--disable-slash-commands".to_string()));
        assert!(a.windows(2).any(|w| w == ["--mcp-config", r#"{"mcpServers":{}}"#]), "没有 MCP 时也要屏蔽用户的 MCP");
        let mut with = ClaudeSpec::new("s".into(), false, String::new(), "/w".into());
        with.mcp_config = Some(r#"{"mcpServers":{"x":{"command":"x"}}}"#.into());
        let b = with.args();
        assert!(b.windows(2).any(|w| w == ["--mcp-config", r#"{"mcpServers":{"x":{"command":"x"}}}"#]));
        assert!(!a.contains(&"--chrome".to_string()), "默认不开 Chrome");
        with.chrome = true;
        assert!(with.args().contains(&"--chrome".to_string()), "集成测试打开 Claude in Chrome");
        assert!(!a.contains(&"--json-schema".to_string()));
        with.schema = Some("{}".into());
        assert!(with.args().windows(2).any(|w| w == ["--json-schema", "{}"]));
        assert!(b.contains(&"--strict-mcp-config".to_string()), "带了自己的 MCP 也照样屏蔽用户的");
        assert!(a.windows(2).any(|w| w == ["--permission-mode", "default"]), "默认权限模式");
        with.permission_mode = "auto".into();
        assert!(with.args().windows(2).any(|w| w == ["--permission-mode", "auto"]), "让 AI 测试用 auto");
        assert!(a.windows(2).any(|w| w == ["--permission-prompt-tool", "stdio"]));
        assert!(a.windows(2).any(|w| w == ["--append-system-prompt", "你是 Alice"]));
        let s = ClaudeSpec::new("sid".into(), true, String::new(), ".".into());
        let a = s.args();
        assert!(a.windows(2).any(|w| w == ["--resume", "sid"]));
        assert!(!a.contains(&"--append-system-prompt".to_string()));
    }

    #[test]
    fn parses_live_fragments_and_tool_results() {
        // 取自真实 CLI 的输出（2026-12-09），字段有删减
        let delta = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"a.txt 的"}},"parent_tool_use_id":null}"#;
        assert_eq!(parse_line(delta), vec![AgentEvent::TextDelta("a.txt 的".into())]);
        let thinking = r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"想"}},"parent_tool_use_id":null}"#;
        assert_eq!(parse_line(thinking), vec![AgentEvent::ThinkingDelta("想".into())]);
        let nested = r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"x"}},"parent_tool_use_id":"t0"}"#;
        assert!(parse_line(nested).is_empty());
        let result = r#"{"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_1","type":"tool_result","content":"hello","is_error":false}]}}"#;
        assert_eq!(parse_line(result), vec![AgentEvent::ToolResult { id: "toolu_1".into(), content: "hello".into(), is_error: false }]);
        let blocks = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t2","is_error":true,"content":[{"type":"text","text":"失败"},{"type":"image"}]}]}}"#;
        assert_eq!(parse_line(blocks), vec![AgentEvent::ToolResult { id: "t2".into(), content: "失败\n（非文字内容）".into(), is_error: true }]);
    }

    #[test]
    fn parse_init_and_text_and_tool() {
        let init = r#"{"type":"system","subtype":"init","session_id":"abc"}"#;
        assert_eq!(parse_line(init), vec![AgentEvent::Init { session_id: "abc".into() }]);
        let asst = r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":""},
            {"type":"text","text":"hi"},{"type":"tool_use","id":"t1","name":"Write","input":{"file_path":"a"}}]}}"#
            .replace('\n', "");
        let ev = parse_line(&asst);
        assert_eq!(ev.len(), 2);
        assert_eq!(ev[0], AgentEvent::Text("hi".into()));
        assert!(matches!(&ev[1], AgentEvent::ToolUse { name, .. } if name == "Write"));
    }

    #[test]
    fn parse_approval() {
        let l = r#"{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"file_path":"/x"},"tool_use_id":"t1"}}"#;
        let ev = parse_line(l);
        assert_eq!(
            ev,
            vec![AgentEvent::Approval(ApprovalRequest {
                request_id: "r1".into(),
                tool_name: "Write".into(),
                tool_use_id: "t1".into(),
                input: json!({"file_path": "/x"}),
            })]
        );
    }

    #[test]
    fn parse_result_and_ratelimit() {
        let l = r#"{"type":"result","subtype":"success","is_error":false,"result":"ok","total_cost_usd":0.1,
            "usage":{"input_tokens":3,"output_tokens":4,"cache_read_input_tokens":5,"cache_creation_input_tokens":6}}"#
            .replace('\n', "");
        let AgentEvent::Result(r) = &parse_line(&l)[0] else { panic!() };
        assert_eq!(r.cost_usd, Some(0.1));
        assert_eq!((r.input_tokens, r.output_tokens), (Some(3), Some(4)));
        let l = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","unifiedWindows":{"five_hour":{"utilization":0.7,"resetsAt":1700000000},"seven_day":{"utilization":0.5}}}}"#;
        assert_eq!(
            parse_line(l),
            vec![AgentEvent::RateLimit { status: "allowed_warning".into(), five_hour: Some(0.7), seven_day: Some(0.5), five_resets_at: Some(1700000000), seven_resets_at: None }]
        );
    }

    #[test]
    fn parse_result_reads_per_model_usage_and_ttft() {
        let l = r#"{"type":"result","subtype":"success","is_error":false,"result":"ok","total_cost_usd":0.3,"ttft_ms":820,"usage":{"input_tokens":3},
            "modelUsage":{"claude-sonnet-5-5":{"inputTokens":2,"outputTokens":14,"cacheReadInputTokens":100,"cacheCreationInputTokens":50,"costUSD":0.25},
                          "claude-haiku-5-5":{"inputTokens":1,"outputTokens":2,"cacheReadInputTokens":0,"cacheCreationInputTokens":0,"costUSD":0.05}}}"#.replace('\n', "");
        let AgentEvent::Result(r) = &parse_line(&l)[0] else { panic!() };
        assert_eq!(r.ttft_ms, Some(820));
        assert_eq!(r.models.len(), 2);
        let sonnet = r.models.iter().find(|m| m.model == "claude-sonnet-5-5").unwrap();
        assert_eq!((sonnet.output, sonnet.cache_read, sonnet.cache_creation, sonnet.cost_usd), (14, 100, 50, Some(0.25)));
        // 没有 modelUsage 的旧输出照常解析
        let AgentEvent::Result(r2) = &parse_line(r#"{"type":"result","subtype":"success","is_error":false,"result":"ok"}"#)[0] else { panic!() };
        assert!(r2.models.is_empty() && r2.ttft_ms.is_none() && r2.structured.is_none());
        let AgentEvent::Result(r3) = &parse_line(r#"{"type":"result","subtype":"success","is_error":false,"result":"x","structured_output":{"cases":[]}}"#)[0] else { panic!() };
        assert_eq!(r3.structured, Some(serde_json::json!({"cases": []})));
    }

    #[test]
    fn unknown_or_garbage_is_ignored() {
        assert!(parse_line("not json").is_empty());
        assert!(parse_line(r#"{"type":"something_new"}"#).is_empty());
    }

    #[test]
    fn sandbox_allows_the_go_module_proxy_and_checksum_database() {
        let v: serde_json::Value = serde_json::from_str(&sandbox_settings(&[PathBuf::from("/x")], &["extra.example.com".to_string()])).unwrap();
        let domains: Vec<&str> = v["sandbox"]["network"]["allowedDomains"].as_array().unwrap().iter().filter_map(|d| d.as_str()).collect();
        for d in ["proxy.golang.org", "sum.golang.org", "extra.example.com", "crates.io", "registry.npmjs.org"] {
            assert!(domains.contains(&d), "沙箱白名单缺少 {d}");
        }
    }

    #[test]
    fn answers_travel_back_in_the_updated_input() {
        let req = ApprovalRequest { request_id: "r".into(), tool_name: "AskUserQuestion".into(), tool_use_id: "t".into(), input: json!({"questions": []}) };
        assert_eq!(permission_body(&req, &Decision::Allow), json!({"behavior": "allow", "updatedInput": {"questions": []}}));
        let answered = json!({"questions": [], "answers": {"问题": "Rust"}});
        assert_eq!(permission_body(&req, &Decision::AllowWith(answered.clone())), json!({"behavior": "allow", "updatedInput": answered}));
        assert_eq!(permission_body(&req, &Decision::Deny("不".into())), json!({"behavior": "deny", "message": "不"}));
        assert!(Decision::AllowWith(json!({})).is_allow() && Decision::Allow.is_allow() && !Decision::Deny(String::new()).is_allow());
    }

    #[test]
    fn 出错原因_登录失效说清怎么办() {
        let auth = TurnResult { is_error: true, subtype: "success".into(), text: "Failed to authenticate: this login reached its time limit and cannot be renewed. Run `claude auth login` to sign in again".into(), ..Default::default() };
        let r = auth.error_reason();
        assert!(r.starts_with("Claude 命令行的登录已失效，在终端运行 claude auth login"), "{r}");
        assert!(!r.contains("（success）"));
        let other = TurnResult { is_error: true, subtype: "success".into(), text: "API Error: 500 overloaded\n详情".into(), ..Default::default() };
        assert_eq!(other.error_reason(), "API Error: 500 overloaded");
        let bare = TurnResult { is_error: true, subtype: "error_max_turns".into(), ..Default::default() };
        assert_eq!(bare.error_reason(), "error_max_turns");
    }
}
