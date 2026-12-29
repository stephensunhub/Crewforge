//! 执行引擎适配器：Claude Code、GitHub Copilot CLI、OpenAI Codex CLI 与 Google Antigravity CLI。
//! 它们对外给出同一种 `AgentEvent` 流，运行器不关心底层是谁；
//! 差别只在权限（Claude 可以边跑边询问人；Copilot 启动时定好允许与拒绝的清单；Codex 和 Antigravity 靠启动时设定的系统沙箱）和计量方式。

pub mod antigravity;
pub mod claude;
pub mod claude_models;
pub mod codex;
pub mod copilot;

use anyhow::Result;
use antigravity::AntigravityProcess;
use claude::{AgentEvent, ApprovalRequest, ClaudeProcess, Decision};
use codex::CodexProcess;
use copilot::CopilotProcess;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::ChildStderr;
use tokio::task::JoinHandle;

/// 后台读取进程的 stderr，只保留末尾 8KB。
pub(crate) struct StderrTail {
    text: Arc<Mutex<String>>,
    reader: Option<JoinHandle<()>>,
}

/// 会话还没正常结束就不要了（点了停止、超时）：它和它起的命令一起结束，不能留着继续改工作区。正常等到退出的不受影响。
fn end(child: &tokio::process::Child) {
    if let Some(pid) = child.id() {
        crate::proc_registry::kill_tree(pid as i32);
    }
}

impl StderrTail {
    pub(crate) fn collect(mut stderr: ChildStderr) -> Self {
        let text = Arc::new(Mutex::new(String::new()));
        let tail = text.clone();
        let reader = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            while let Ok(n) = stderr.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let mut t = tail.lock().unwrap();
                t.push_str(&String::from_utf8_lossy(&buf[..n]));
                if t.len() > 8192 {
                    let cut = t.len() - 8192;
                    let cut = (cut..t.len()).find(|i| t.is_char_boundary(*i)).unwrap_or(t.len());
                    t.drain(..cut);
                }
            }
        });
        Self { text, reader: Some(reader) }
    }

    /// 等 stderr 读完再返回：stdout 先结束不代表 stderr 已经读到。
    /// CLI 留下的子进程可能一直占着 stderr，所以最多等 2 秒，超时就用已经读到的部分。
    pub(crate) async fn read(&mut self) -> String {
        if let Some(reader) = self.reader.as_mut()
            && tokio::time::timeout(Duration::from_secs(2), reader).await.is_ok()
        {
            self.reader = None;
        }
        self.text.lock().unwrap().clone()
    }
}

/// 按固定格式交的报告，记成和 Claude 一样的 `StructuredOutput` 工具调用：执行记录里按这个名字显示成逐项核对。
pub(crate) fn report_events(report: &serde_json::Value) -> [AgentEvent; 2] {
    let id = uuid::Uuid::new_v4().to_string();
    [
        AgentEvent::ToolUse { id: id.clone(), name: "StructuredOutput".into(), input: report.clone() },
        AgentEvent::ToolResult { id, content: String::new(), is_error: false },
    ]
}

/// 正在运行的员工进程。
pub enum AgentProcess {
    Claude(ClaudeProcess),
    Copilot(CopilotProcess),
    Codex(CodexProcess),
    Antigravity(AntigravityProcess),
}

impl AgentProcess {
    pub async fn next_event(&mut self) -> Result<Option<AgentEvent>> {
        match self {
            Self::Claude(p) => p.next_event().await,
            Self::Copilot(p) => p.next_event().await,
            Self::Codex(p) => p.next_event().await,
            Self::Antigravity(p) => p.next_event().await,
        }
    }
    pub async fn respond(&mut self, req: &ApprovalRequest, d: &Decision) -> Result<()> {
        match self {
            Self::Claude(p) => p.respond(req, d).await,
            Self::Copilot(p) => p.respond(req, d).await,
            Self::Codex(p) => p.respond(req, d).await,
            Self::Antigravity(p) => p.respond(req, d).await,
        }
    }
    pub async fn finish(&mut self) -> Result<()> {
        match self {
            Self::Claude(p) => p.finish().await,
            Self::Copilot(p) => p.finish().await,
            Self::Codex(p) => p.finish().await,
            Self::Antigravity(p) => p.finish().await,
        }
    }
    pub async fn kill(&mut self) {
        match self {
            Self::Claude(p) => p.kill().await,
            Self::Copilot(p) => p.kill().await,
            Self::Codex(p) => p.kill().await,
            Self::Antigravity(p) => p.kill().await,
        }
    }
    /// 进程的错误输出（末尾部分）；会先等它读完。
    pub async fn stderr_tail(&mut self) -> String {
        match self {
            Self::Claude(p) => p.stderr_tail().await,
            Self::Copilot(p) => p.stderr_tail().await,
            Self::Codex(p) => p.stderr_tail().await,
            Self::Antigravity(p) => p.stderr_tail().await,
        }
    }
}
