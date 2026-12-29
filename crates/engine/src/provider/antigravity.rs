//! Google Antigravity CLI 适配器（`agy -p … --output-format stream-json`，每行一个 JSON 事件）。
//!
//! 与 Claude 适配器的关键差异（见 docs/决策记录/接入Antigravity引擎.md）：
//! - 无界面模式问不了人：需要批准的操作直接拒绝，而且这一轮到此结束。能做什么由 `--settings` 传进去的沙箱和放行规则决定。
//! - 没有系统提示参数：角色设定放在新会话第一条消息开头。
//! - 会话编号由它分配。`result` 里的用量是整个会话的累计值，这里改用各步骤相加，就是本次的。

use super::claude::{AgentEvent, ApprovalRequest, Decision, TurnResult};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, ChildStdout, Command};

/// 调试工具（见 debug::mcp）只能从工作区里的插件读，没有按次传的参数。放在这里，跑完删掉。
const PLUGIN: &str = ".agents/plugins/crewforge";

/// Crewforge 自己的调试工具怎么连。
#[derive(Debug, Clone)]
pub struct Debugging {
    /// 有哪些工具：web、app 或 all。它把工具说明存在各工作区共用的目录里，按服务名分开
    pub kind: &'static str,
    pub url: String,
    pub token: String,
}

impl Debugging {
    /// 它给服务起的名字：插件名加服务名。
    fn server(&self) -> String {
        format!("{}_{}", crate::debug::MCP_NAME, self.kind)
    }
}

/// 写在工作区里的插件，丢掉就删。
struct Plugin(PathBuf);

impl Plugin {
    fn write(cwd: &Path, debugging: &Debugging) -> Result<Self> {
        let dir = cwd.join(PLUGIN);
        std::fs::create_dir_all(&dir).with_context(|| format!("无法创建 {}", dir.display()))?;
        let plugin = Self(dir);
        let write = |name: &str, text: String| std::fs::write(plugin.0.join(name), text).with_context(|| format!("无法写入 {PLUGIN}/{name}"));
        // 先写忽略：万一没删成，也不会混进角色的改动里
        write(".gitignore", "*\n".into())?;
        write("plugin.json", json!({"name": crate::debug::MCP_NAME}).to_string())?;
        write("mcp_config.json", json!({"mcpServers": {debugging.kind: {"url": debugging.url, "headers": {"Authorization": format!("Bearer {}", debugging.token)}}}}).to_string())?;
        Ok(plugin)
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        // 删不掉也不影响：git 忽略它，凭证也已经失效，下次执行会覆盖
        let _ = std::fs::remove_dir_all(&self.0);
        // 上两级是我们建的才会是空的；项目自己有东西就删不掉，正好留着
        for dir in self.0.ancestors().skip(1).take(2) {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// 读文件放行：和另外几个引擎一样能读工作区外（依赖源码等）。不放行的话读一次就整轮结束。
const READ_ALL: &str = "read_file(*)";

/// 官方安装脚本装在 ~/.local/bin，从 Finder 启动或在脚本里时它不一定在 PATH。
pub fn default_program() -> String {
    let on_path = std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("agy").is_file()));
    let local = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/bin/agy")).filter(|p| p.is_file());
    match local {
        Some(p) if !on_path => p.to_string_lossy().into_owned(),
        _ => "agy".into(),
    }
}

/// 解析 `agy models` 的输出：每行“编号<Tab>显示名”。
pub fn parse_models(output: &str) -> Vec<String> {
    output.lines().filter_map(|l| l.split_once('\t')).map(|(id, _)| id.trim().to_string()).filter(|id| !id.is_empty()).collect()
}

/// 事件里只有指定了模型时才带模型名；实际用的在本次执行的日志里。
fn model_in_log(log: &str) -> Option<String> {
    let line = log.lines().rev().find(|l| l.contains("Propagating selected model override"))?;
    let rest = line.split_once("label=\"")?.1;
    Some(rest.split_once('"')?.0.to_string())
}

#[derive(Debug, Clone)]
pub struct AntigravitySpec {
    /// 续接时是它之前给的会话编号；新会话不用
    pub session_id: String,
    pub resume: bool,
    pub persona: String,
    pub cwd: PathBuf,
    pub program: String,
    pub model: Option<String>,
    /// 只读：沙箱不允许写工作区，也不放行任何域名
    pub read_only: bool,
    /// 工作区之外还能写的目录
    pub writable: Vec<PathBuf>,
    /// 命令能访问的域名
    pub domains: Vec<String>,
    pub debugging: Option<Debugging>,
    /// 要求按这个 JSON Schema 交报告
    pub schema: Option<String>,
}

impl AntigravitySpec {
    pub fn new(session_id: String, resume: bool, persona: String, cwd: PathBuf) -> Self {
        Self { session_id, resume, persona, cwd, program: default_program(), model: None, read_only: false, writable: Vec::new(), domains: Vec::new(), debugging: None, schema: None }
    }

    /// 只对本次会话生效的设置。用户自己 settings.json 里的放行规则仍然叠加，CLI 没有屏蔽的办法。
    pub fn settings(&self) -> Value {
        // 规则要写真实路径（/tmp 是软链接）；不存在的目录不写
        let real = |p: &Path| std::fs::canonicalize(p).ok().map(|p| p.to_string_lossy().into_owned());
        let cwd = real(&self.cwd).unwrap_or_else(|| self.cwd.to_string_lossy().into_owned());
        let permissions = if self.read_only {
            json!({"allow": [READ_ALL], "deny": [format!("write_file({cwd})")]})
        } else {
            let mut allow = vec![READ_ALL.to_string(), format!("write_file({cwd})")];
            allow.extend(self.writable.iter().filter_map(|p| real(p)).map(|p| format!("write_file({p})")));
            allow.extend(self.domains.iter().map(|d| format!("read_url({d})")));
            // 只放行这一组：它们只操作本工作区，启动命令人已经确认过
            allow.extend(self.debugging.iter().map(|d| format!("mcp({}/*)", d.server())));
            json!({"allow": allow})
        };
        json!({"enableTerminalSandbox": true, "toolPermission": "proceed-in-sandbox", "permissions": permissions})
    }

    pub fn args(&self, prompt: &str, log: &Path) -> Vec<String> {
        let mut a: Vec<String> = ["--output-format", "stream-json", "--sandbox", "--mode", "accept-edits", "--disable-slash-commands"].map(String::from).into();
        a.push("--settings".into());
        a.push(self.settings().to_string());
        a.push("--log-file".into());
        a.push(log.to_string_lossy().into_owned());
        if let Some(m) = self.model.as_deref().filter(|m| !m.is_empty()) {
            a.push("--model".into());
            a.push(m.into());
        }
        if let Some(schema) = &self.schema {
            a.push("--json-schema".into());
            a.push(schema.clone());
        }
        if self.resume {
            a.push("--conversation".into());
            a.push(self.session_id.clone());
        }
        let text = if !self.resume && !self.persona.trim().is_empty() {
            format!("[你的角色设定]\n{}\n\n[任务]\n{prompt}", self.persona.trim())
        } else {
            prompt.to_string()
        };
        // 用 = 连起来：提示词以 - 开头时不会被当成参数
        a.push(format!("--print={text}"));
        a
    }
}

/// 把 Antigravity 的事件流翻译成统一的 `AgentEvent`。
pub struct AntigravityParser {
    model: Option<String>,
    session_id: String,
    started: bool,
    /// 按步骤攒的回复文字
    texts: HashMap<u64, String>,
    /// 已经报过开始的工具步骤
    tools: HashSet<u64>,
    last_text: String,
    /// 要求按格式交报告
    reporting: bool,
    usage: Option<(u64, u64, u64)>,
    /// 步骤编号在一个会话里递增，但不同会话会重复，加前缀免得记录撞在一起
    prefix: String,
}

impl AntigravityParser {
    pub fn new(model: Option<String>) -> Self {
        Self {
            model,
            session_id: String::new(),
            started: false,
            texts: HashMap::new(),
            tools: HashSet::new(),
            last_text: String::new(),
            reporting: false,
            usage: None,
            prefix: uuid::Uuid::new_v4().to_string(),
        }
    }

    /// 要求了格式的，回复是 JSON 报告，不当成说的话。
    pub fn reporting(mut self, on: bool) -> Self {
        self.reporting = on;
        self
    }

    pub fn feed(&mut self, line: &str) -> Vec<AgentEvent> {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return Vec::new() };
        let mut out = Vec::new();
        match v["event"].as_str() {
            Some("init") => self.session_id = v["conversation_id"].as_str().unwrap_or_default().into(),
            Some("step_update") => self.step(&v["step_update"], &mut out),
            Some("result") => {
                let result = self.result(&v["result"]);
                out.extend(result.structured.iter().flat_map(super::report_events));
                out.push(AgentEvent::Result(result));
            }
            _ => {}
        }
        out
    }

    fn step(&mut self, s: &Value, out: &mut Vec<AgentEvent>) {
        let kind = s["step_type"].as_str().unwrap_or_default();
        if !matches!(kind, "agent_response" | "tool") {
            return;
        }
        // 模型真的动起来了才算会话建好
        if !self.started && !self.session_id.is_empty() {
            self.started = true;
            out.push(AgentEvent::Init { session_id: self.session_id.clone() });
        }
        if let Some(u) = s["usage"].as_object() {
            let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
            let (input, output, cached) = self.usage.unwrap_or_default();
            self.usage = Some((input + n("input_tokens"), output + n("output_tokens"), cached + n("cache_read_tokens")));
        }
        let index = s["step_index"].as_u64().unwrap_or(0);
        let finished = s["state"] != "ACTIVE";
        if kind == "agent_response" {
            if let Some(delta) = s["text_delta"].as_str().filter(|t| !t.is_empty()) {
                let text = self.texts.entry(index).or_default();
                text.push_str(delta);
                if !(self.reporting && text.trim_start().starts_with('{')) {
                    out.push(AgentEvent::TextDelta(delta.into()));
                }
            }
            if finished
                && let Some(text) = self.texts.remove(&index)
                && !text.trim().is_empty()
            {
                self.last_text = text.clone();
                // 报告在 result 里还有一份，从那里记
                if !(self.reporting && serde_json::from_str::<Value>(&text).is_ok_and(|v| v.is_object())) {
                    out.push(AgentEvent::Text(text));
                }
            }
            return;
        }
        let id = format!("{}:{index}", self.prefix);
        let info = &s["tool_info"];
        if self.tools.insert(index) {
            let params = &info["parameters"];
            let mcp;
            let (name, input) = match s["tool_name"].as_str().unwrap_or("tool") {
                "run_command" => ("Bash", json!({"command": params["CommandLine"]})),
                "write_file" | "edit_file" => ("Edit", json!({"file_path": params["Path"]})),
                "read_file" => ("Read", json!({"file_path": params["Path"]})),
                "call_mcp_tool" => {
                    let text = |key: &str| params[key].as_str().unwrap_or_default();
                    // 我们的工具按种类起了不同的服务名，记录里和别的引擎写成一样的
                    let server = if text("ServerName").starts_with(&format!("{}_", crate::debug::MCP_NAME)) { crate::debug::MCP_NAME } else { text("ServerName") };
                    mcp = format!("mcp__{server}__{}", text("ToolName"));
                    (mcp.as_str(), params["Arguments"].clone())
                }
                other => (other, params.clone()),
            };
            out.push(AgentEvent::ToolUse { id: id.clone(), name: name.into(), input });
        }
        if finished {
            let error = info["error"]["message"].as_str();
            let content = error.or_else(|| info["output"].as_str()).unwrap_or_default();
            out.push(AgentEvent::ToolResult { id, content: content.into(), is_error: s["state"] == "ERROR" });
        }
    }

    fn result(&mut self, r: &Value) -> TurnResult {
        let status = r["status"].as_str().unwrap_or_default();
        let response = r["response"].as_str().unwrap_or_default().trim();
        let denied: Vec<&str> = r["denied_actions"].as_array().into_iter().flatten().filter_map(|d| d["action"].as_str()).collect();
        // 被拒绝后这一轮直接结束：状态仍是 SUCCESS，回复是空的
        let stopped = !denied.is_empty() && response.is_empty();
        let is_error = status != "SUCCESS" || stopped;
        let text = if stopped {
            format!("需要“{}”权限的操作被拒绝（无界面模式问不了人），这一轮提前结束", denied.join("、"))
        } else if is_error {
            r["error"].as_str().unwrap_or(status).to_string()
        } else if response.is_empty() {
            self.last_text.clone()
        } else {
            response.to_string()
        };
        TurnResult {
            is_error,
            subtype: status.to_lowercase(),
            text,
            structured: r.get("structured_output").filter(|s| self.reporting && s.is_object()).cloned(),
            input_tokens: self.usage.map(|u| u.0),
            output_tokens: self.usage.map(|u| u.1),
            cache_read_tokens: self.usage.map(|u| u.2),
            provider: Some("antigravity".into()),
            model: self.model.clone(),
            ..Default::default()
        }
    }
}

pub struct AntigravityProcess {
    child: Child,
    /// 登记在案：应用退出时会被统一终止，进程结束或丢弃时自动取消登记
    _registered: Option<crate::proc_registry::Registered>,
    stdout: BufReader<ChildStdout>,
    pending: VecDeque<AgentEvent>,
    parser: AntigravityParser,
    stderr: super::StderrTail,
    /// 本次执行的 CLI 日志，读完模型名就删
    log: PathBuf,
    /// 执行期间放在工作区里，结束就删
    _plugin: Option<Plugin>,
}

impl AntigravityProcess {
    pub async fn spawn(spec: &AntigravitySpec, prompt: &str) -> Result<Self> {
        let plugin = spec.debugging.as_ref().map(|d| Plugin::write(&spec.cwd, d)).transpose()?;
        let log = std::env::temp_dir().join(format!("crewforge-agy-{}.log", uuid::Uuid::new_v4()));
        let mut cmd = Command::new(&spec.program);
        cmd.args(spec.args(prompt, &log))
            .current_dir(&spec.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn().with_context(|| format!("启动 {} 失败", spec.program))?;
        let stdout = BufReader::new(child.stdout.take().context("无法获取 stdout")?);
        let stderr = super::StderrTail::collect(child.stderr.take().context("无法获取 stderr")?);
        let registered = child.id().and_then(crate::proc_registry::register);
        Ok(Self { child, _registered: registered, stdout, pending: VecDeque::new(), parser: AntigravityParser::new(spec.model.clone()).reporting(spec.schema.is_some()), stderr, log, _plugin: plugin })
    }

    pub async fn next_event(&mut self) -> Result<Option<AgentEvent>> {
        loop {
            if let Some(mut e) = self.pending.pop_front() {
                if let AgentEvent::Result(result) = &mut e
                    && let Some(model) = std::fs::read_to_string(&self.log).ok().as_deref().and_then(model_in_log)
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

impl Drop for AntigravityProcess {
    fn drop(&mut self) {
        // 临时日志删不掉也无妨，系统会清临时目录
        let _ = std::fs::remove_file(&self.log);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(dir: &Path, resume: bool) -> AntigravitySpec {
        let mut s = AntigravitySpec::new("c-1".into(), resume, "你是开发".into(), dir.into());
        s.writable = vec![dir.into(), "/nonexistent-dir".into()];
        s.domains = vec!["crates.io".into()];
        s
    }

    #[test]
    fn a_new_session_carries_persona_and_sandbox_rules() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(tmp.path()).unwrap().to_string_lossy().into_owned();
        let s = spec(tmp.path(), false);
        let settings = s.settings();
        assert_eq!(settings["enableTerminalSandbox"], true);
        assert_eq!(settings["permissions"]["allow"], json!(["read_file(*)", format!("write_file({dir})"), format!("write_file({dir})"), "read_url(crates.io)"]));
        let a = s.args("-改一下", Path::new("/l"));
        assert!(!a.contains(&"--conversation".to_string()));
        assert_eq!(a.last().unwrap(), "--print=[你的角色设定]\n你是开发\n\n[任务]\n-改一下");
    }

    #[test]
    fn resuming_drops_the_persona_and_read_only_denies_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = spec(tmp.path(), true);
        s.read_only = true;
        let a = s.args("再看看", Path::new("/l"));
        assert!(a.windows(2).any(|w| w == ["--conversation", "c-1"]));
        assert_eq!(a.last().unwrap(), "--print=再看看");
        let rules = s.settings()["permissions"].to_string();
        assert!(rules.contains("\"deny\":[\"write_file(") && !rules.contains("read_url"), "{rules}");
    }

    #[test]
    fn events_map_to_the_shared_stream_and_usage_adds_up_the_steps() {
        let mut p = AntigravityParser::new(None);
        let mut events = Vec::new();
        for line in [
            r#"{"event":"init","conversation_id":"c-1","init":{}}"#,
            r#"{"event":"step_update","step_update":{"step_index":0,"state":"DONE","step_type":"user_input"}}"#,
            r#"{"event":"step_update","step_update":{"step_index":1,"state":"ACTIVE","step_type":"tool","tool_name":"run_command","tool_info":{"parameters":{"CommandLine":"ls"}}}}"#,
            r#"{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"tool","tool_name":"run_command","tool_info":{"parameters":{"CommandLine":"ls"},"output":"a"}}}"#,
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"ACTIVE","step_type":"agent_response","text_delta":"好"}}"#,
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"agent_response","text_delta":"了","usage":{"input_tokens":10,"output_tokens":3,"cache_read_tokens":7}}}"#,
            r#"{"event":"result","result":{"status":"SUCCESS","response":"好了\n","usage":{"input_tokens":999}}}"#,
        ] {
            events.extend(p.feed(line));
        }
        assert_eq!(events[0], AgentEvent::Init { session_id: "c-1".into() });
        let AgentEvent::ToolUse { id, name, input } = &events[1] else { panic!("{events:?}") };
        assert_eq!((name.as_str(), input["command"].as_str()), ("Bash", Some("ls")));
        assert_eq!(events[2], AgentEvent::ToolResult { id: id.clone(), content: "a".into(), is_error: false });
        assert_eq!(events[5], AgentEvent::Text("好了".into()));
        let AgentEvent::Result(r) = &events[6] else { panic!("{events:?}") };
        assert_eq!((r.is_error, r.text.as_str(), r.input_tokens, r.output_tokens, r.cache_read_tokens), (false, "好了", Some(10), Some(3), Some(7)));
    }

    #[test]
    fn the_debug_plugin_lives_only_while_the_run_does() {
        let tmp = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| String::from_utf8(std::process::Command::new("git").current_dir(tmp.path()).args(args).output().unwrap().stdout).unwrap();
        git(&["init", "-q"]);
        let mut s = spec(tmp.path(), false);
        assert!(!s.settings().to_string().contains("mcp("));
        let debugging = Debugging { kind: "web", url: "http://127.0.0.1:1/mcp".into(), token: "秘密".into() };
        s.debugging = Some(debugging.clone());
        assert!(s.settings()["permissions"]["allow"].as_array().unwrap().contains(&json!("mcp(crewforge_web/*)")));
        assert!(!s.args("x", Path::new("/l")).join(" ").contains("秘密"));
        let plugin = Plugin::write(tmp.path(), &debugging).unwrap();
        let config: Value = serde_json::from_str(&std::fs::read_to_string(tmp.path().join(PLUGIN).join("mcp_config.json")).unwrap()).unwrap();
        assert_eq!(config["mcpServers"]["web"]["headers"]["Authorization"], "Bearer 秘密");
        assert_eq!(git(&["status", "--porcelain"]), "", "不会混进角色的改动");
        drop(plugin);
        assert!(!tmp.path().join(".agents").exists());
        // 项目自己有 .agents 的，只删我们的
        std::fs::create_dir_all(tmp.path().join(".agents/plugins/own")).unwrap();
        drop(Plugin::write(tmp.path(), &debugging).unwrap());
        assert!(tmp.path().join(".agents/plugins/own").exists() && !tmp.path().join(PLUGIN).exists());
    }

    #[test]
    fn a_report_in_the_asked_format_is_not_shown_as_words() {
        let mut s = spec(Path::new("/w"), false);
        s.schema = Some("{格式}".into());
        assert!(s.args("测", Path::new("/l")).windows(2).any(|w| w == ["--json-schema", "{格式}"]));
        let mut p = AntigravityParser::new(None).reporting(true);
        let mut events = Vec::new();
        for line in [
            r#"{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"先打开页面"}}"#,
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"ACTIVE","step_type":"agent_response","text_delta":"{\"cases\":"}}"#,
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"agent_response","text_delta":"[]}"}}"#,
            r#"{"event":"result","result":{"status":"SUCCESS","response":"{\"cases\":[]}","structured_output":{"cases":[]}}}"#,
        ] {
            events.extend(p.feed(line));
        }
        assert_eq!(events[..2], [AgentEvent::TextDelta("先打开页面".into()), AgentEvent::Text("先打开页面".into())]);
        assert!(matches!(&events[2..4], [AgentEvent::ToolUse { name, input, .. }, AgentEvent::ToolResult { is_error: false, .. }] if name == "StructuredOutput" && *input == json!({"cases": []})), "{events:?}");
        let AgentEvent::Result(r) = &events[4] else { panic!("{events:?}") };
        assert_eq!((r.is_error, &r.structured), (false, &Some(json!({"cases": []}))));
    }

    #[test]
    fn debug_tool_calls_look_the_same_as_claudes() {
        // 取自真实 CLI 的输出（2026-12-29），字段有删减
        let mut p = AntigravityParser::new(None);
        let mut events = Vec::new();
        for line in [
            r#"{"event":"step_update","step_update":{"step_index":6,"state":"ACTIVE","step_type":"tool","tool_name":"call_mcp_tool","tool_info":{"name":"call_mcp_tool","parameters":{"Arguments":{"ref":4},"ServerName":"crewforge_web","ToolName":"browser_click"}}}}"#,
            r#"{"event":"step_update","step_update":{"step_index":6,"state":"ERROR","step_type":"tool","tool_name":"call_mcp_tool","tool_info":{"name":"call_mcp_tool","parameters":{"Arguments":{"ref":4},"ServerName":"crewforge_web","ToolName":"browser_click"},"output":"点不到","error":{"message":"点不到"}}}}"#,
            r#"{"event":"step_update","step_update":{"step_index":7,"state":"ACTIVE","step_type":"tool","tool_name":"call_mcp_tool","tool_info":{"parameters":{"Arguments":{},"ServerName":"别的","ToolName":"x"}}}}"#,
        ] {
            events.extend(p.feed(line));
        }
        let AgentEvent::ToolUse { name, input, .. } = &events[0] else { panic!("{events:?}") };
        assert_eq!((name.as_str(), &input["ref"]), ("mcp__crewforge__browser_click", &json!(4)));
        assert!(matches!(&events[1], AgentEvent::ToolResult { content, is_error: true, .. } if content == "点不到"));
        assert!(matches!(&events[2], AgentEvent::ToolUse { name, .. } if name == "mcp__别的__x"));
    }

    #[test]
    fn a_denied_action_that_ends_the_turn_is_an_error() {
        let mut p = AntigravityParser::new(None);
        let events = p.feed(r#"{"event":"result","result":{"status":"SUCCESS","response":"","denied_actions":[{"action":"command"}]}}"#);
        let AgentEvent::Result(r) = &events[0] else { panic!("{events:?}") };
        assert!(r.is_error && r.error_reason().contains("command"));
    }

    #[test]
    fn model_names_come_from_the_log_and_the_list() {
        let log = "I x] Propagating selected model override to backend: label=\"Old\"\nI x] Propagating selected model override to backend: label=\"Gemini (High)\"\n";
        assert_eq!(model_in_log(log).as_deref(), Some("Gemini (High)"));
        assert_eq!(model_in_log("nothing"), None);
        assert_eq!(parse_models("Fetching available models...\ngemini-a\tGemini A\n"), vec!["gemini-a"]);
    }
}
