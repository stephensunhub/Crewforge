//! 给模型用的入口：一个只监听本机的 MCP 服务（Streamable HTTP，每次请求直接回 JSON）。
//!
//! 每次执行开始时发一个凭证，凭它认出是哪个工作区，执行结束就失效。模型看不到、也不能指定工作区。

use super::{Host, Hold, ServiceState, page};
use anyhow::{Context, Result, bail};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const NAME: &str = "crewforge";
/// 这些工具在 Claude Code 里的名字都以它开头
pub const TOOL_PREFIX: &str = "mcp__crewforge__";
/// 一次调用最多等服务启动多久：再久 CLI 可能当成超时。没等到的在后台接着启动
const PATIENCE: Duration = Duration::from_secs(50);
const LOG_LINES: usize = 100;
const BODY_LIMIT: usize = 1 << 20;

const GUIDE: &str = "这些工具操作你这个工作区自己的产品服务和浏览器，和别的需求互不影响。改了界面或网页的行为，就用它们实际打开看一遍，再说做完了。\n\
顺序：service_start 启动服务 → browser_open 打开页面 → browser_read 读内容 → 按编号点击、输入 → 再读一遍核对。\n\
- 核对文字和数字用 browser_read；看布局、颜色、画布时才用 browser_screenshot。\n\
- 编号来自最近一次 browser_read，页面变了要重新读。\n\
- 改完代码：有热更新的直接重读；改了依赖或配置用 service_restart。服务起不来先看它给的日志，缺依赖就自己安装。\n\
- 不要用命令自己另起一个服务，也不要用别的浏览器或脚本代替。\n\
- 数据库等后端可能和别的需求共用，不要清空或批量改数据。测试账号自己在本地产品里注册。";

#[derive(Default)]
pub(super) struct Entry {
    port: tokio::sync::OnceCell<u16>,
    /// 凭证 → 工作区
    tokens: Mutex<HashMap<String, PathBuf>>,
}

/// 一次执行的使用权；丢掉就失效。拿着它时这个工作区不会因为闲置被关。
pub struct Access {
    host: Arc<Host>,
    token: String,
    port: u16,
    _hold: Hold,
}

impl Access {
    /// 给 Claude Code 的 `--mcp-config`。
    pub fn claude_config(&self) -> String {
        json!({"mcpServers": {NAME: {"type": "http", "url": format!("http://127.0.0.1:{}/mcp", self.port), "headers": {"Authorization": format!("Bearer {}", self.token)}}}}).to_string()
    }
}

impl Drop for Access {
    fn drop(&mut self) {
        self.host.entry.tokens.lock().unwrap().remove(&self.token);
    }
}

impl Host {
    /// 这个工作区能不能给模型用：项目写了启动命令，并且人确认过。
    pub async fn is_ready(&self, worktree: &Path) -> Result<bool> {
        Ok(!matches!(self.service_state(worktree).await?, ServiceState::NotSet | ServiceState::Unconfirmed { .. }))
    }

    /// 给一次执行发凭证。
    pub async fn grant(self: &Arc<Self>, worktree: &Path) -> Result<Access> {
        let port = *self.entry.port.get_or_try_init(|| listen(self.clone())).await?;
        let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        let hold = self.hold(worktree)?;
        self.entry.tokens.lock().unwrap().insert(token.clone(), worktree.into());
        Ok(Access { host: self.clone(), token, port, _hold: hold })
    }
}

async fn listen(host: Arc<Host>) -> Result<u16> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.context("无法启动调试工具的本机服务")?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                // 比如打开的文件太多：等一下再收
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            let host = host.clone();
            tokio::spawn(async move {
                let serve = hyper::service::service_fn(|request| answer(&host, request));
                // 对方断开也会报错，不用管
                let _ = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(stream), serve).await;
            });
        }
    });
    Ok(port)
}

async fn answer(host: &Arc<Host>, request: Request<Incoming>) -> Result<Response<Full<Bytes>>, hyper::http::Error> {
    let plain = |status: StatusCode| Response::builder().status(status).body(Full::default());
    let token = request.headers().get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or_default();
    let Some(worktree) = host.entry.tokens.lock().unwrap().get(token).cloned() else { return plain(StatusCode::UNAUTHORIZED) };
    // 不主动推消息，也没有会话要关
    if request.method() != Method::POST {
        return plain(StatusCode::METHOD_NOT_ALLOWED);
    }
    let Ok(body) = Limited::new(request.into_body(), BODY_LIMIT).collect().await else { return plain(StatusCode::PAYLOAD_TOO_LARGE) };
    let Ok(message) = serde_json::from_slice::<Value>(&body.to_bytes()) else { return plain(StatusCode::BAD_REQUEST) };
    // 没有编号的是通知，不用回
    let Some(id) = message.get("id").filter(|id| !id.is_null()) else { return plain(StatusCode::ACCEPTED) };
    let params = &message["params"];
    let outcome = match message["method"].as_str().unwrap_or_default() {
        "initialize" => json!({"result": {
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-03-26"),
            "capabilities": {"tools": {}}, "serverInfo": {"name": NAME, "version": env!("CARGO_PKG_VERSION")}, "instructions": GUIDE,
        }}),
        "ping" => json!({"result": {}}),
        "tools/list" => json!({"result": {"tools": tools()}}),
        "tools/call" => {
            let args = &params["arguments"];
            let result = match call(host, &worktree, params["name"].as_str().unwrap_or_default(), args).await {
                Ok(Reply::Text(text)) => json!({"content": [{"type": "text", "text": text}]}),
                Ok(Reply::Picture(data)) => json!({"content": [{"type": "image", "data": data, "mimeType": "image/jpeg"}]}),
                Err(e) => json!({"content": [{"type": "text", "text": format!("{e:#}")}], "isError": true}),
            };
            json!({"result": result})
        }
        other => json!({"error": {"code": -32601, "message": format!("没有这个方法：{other}")}}),
    };
    let mut reply = json!({"jsonrpc": "2.0", "id": id});
    reply.as_object_mut().into_iter().for_each(|r| r.extend(outcome.as_object().cloned().unwrap_or_default()));
    Response::builder().header("content-type", "application/json").body(Full::from(reply.to_string()))
}

enum Reply {
    Text(String),
    Picture(String),
}

fn tools() -> Vec<Value> {
    let tool = |name: &str, description: &str, properties: Value, required: &[&str]| json!({"name": name, "description": description, "inputSchema": {"type": "object", "properties": properties, "required": required, "additionalProperties": false}});
    let number = json!({"type": "integer", "description": "browser_read 给的编号"});
    vec![
        tool("service_start", "启动本工作区的产品服务，等到能打开；已经在运行就直接返回地址。起不来时返回日志", json!({}), &[]),
        tool("service_restart", "重启产品服务（改了依赖或配置后用）", json!({}), &[]),
        tool("service_stop", "停止产品服务", json!({}), &[]),
        tool("service_logs", "看产品服务的状态和最近的日志", json!({}), &[]),
        tool("browser_open", "在浏览器里打开产品的一个页面", json!({"url": {"type": "string", "description": "产品里的路径，如 /orders?id=1，也可以写完整地址；不写就是首页"}}), &[]),
        tool("browser_read", "读当前页面：一行一项，每项都有编号，可以按编号操作", json!({}), &[]),
        tool("browser_click", "点击一项", json!({"ref": number}), &["ref"]),
        tool("browser_type", "把输入框的内容换成 text；下拉框是选中名字为 text 的那一项", json!({"ref": number, "text": {"type": "string"}}), &["ref", "text"]),
        tool("browser_key", "按键，作用在光标所在处", json!({"key": {"type": "string", "description": "如 Enter、Escape、ArrowDown、Shift+Tab、Meta+a"}}), &["key"]),
        tool("browser_scroll", "滚动大半屏", json!({"direction": {"type": "string", "enum": ["down", "up"]}, "ref": {"type": "integer", "description": "要滚的是页面里带滚动条的区域时，写其中一项的编号"}}), &["direction"]),
        tool("browser_dialog", "处理页面弹出的提示框、确认框、输入框", json!({"accept": {"type": "boolean", "description": "true 是确定，false 是取消"}, "text": {"type": "string", "description": "输入框要填的内容"}}), &["accept"]),
        tool("browser_screenshot", "截当前看得见的画面，用来看布局、颜色和画布", json!({}), &[]),
        tool("browser_problems", "看上次查看以后的控制台报错和失败的请求", json!({}), &[]),
    ]
}

async fn call(host: &Arc<Host>, worktree: &Path, name: &str, args: &Value) -> Result<Reply> {
    let known = tools().into_iter().find(|t| t["name"] == name).with_context(|| format!("没有这个工具：{name}"))?;
    // 写错名字的参数不能悄悄忽略：比如以为打开了某一页，其实是首页
    let allowed = &known["inputSchema"]["properties"];
    if let Some(odd) = args.as_object().into_iter().flatten().map(|(k, _)| k).find(|k| allowed.get(k.as_str()).is_none()) {
        bail!("没有参数 {odd}，可以写的有：{}", allowed.as_object().into_iter().flatten().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join("、"));
    }
    let number = |required: bool| -> Result<Option<usize>> {
        match &args["ref"] {
            Value::Null if !required => Ok(None),
            // 模型有时把编号写成文字
            v => Ok(Some(v.as_u64().or_else(|| v.as_str()?.trim().parse().ok()).context("ref 要写 browser_read 给的编号")? as usize)),
        }
    };
    let text = |name: &str| args[name].as_str().with_context(|| format!("要写 {name}"));
    if name.starts_with("browser_") {
        host.wait_for_person(worktree, PATIENCE).await?;
    }
    // 操作之后说明做了什么、页面现在怎么样
    let done = async |c: &super::Chrome, what: String| Ok(Reply::Text(format!("{what}\n{}", c.state().await?)));
    match name {
        "service_start" | "service_restart" => start(host, worktree, name == "service_restart").await.map(Reply::Text),
        "service_stop" => {
            host.stop_service(worktree).await?;
            Ok(Reply::Text("已经停止".into()))
        }
        "service_logs" => {
            let state = match host.service_state(worktree).await? {
                ServiceState::NotSet => "项目里没有启动命令".into(),
                ServiceState::Unconfirmed { command } => format!("启动命令改过，要提出人在 Crewforge 里重新确认才能运行：{command}"),
                ServiceState::Stopped => "没有启动".into(),
                ServiceState::Starting => "还在启动".into(),
                ServiceState::Failed { .. } => "上次没启动成功".into(),
                ServiceState::Running { url } => format!("正在运行：{url}"),
                ServiceState::Exited { how } => format!("自己{how}"),
            };
            Ok(Reply::Text(format!("状态：{state}\n\n{}", host.service_log(worktree, LOG_LINES)?)))
        }
        "browser_open" => {
            let path = args["url"].as_str().unwrap_or_default();
            host.with_chrome(worktree, async |c| {
                c.ensure_no_dialog()?;
                c.open(&c.address(path)).await?;
                c.settle().await?;
                done(c, "已打开".into()).await
            })
            .await
        }
        "browser_read" => host.with_chrome(worktree, async |c| c.read().await.map(Reply::Text)).await,
        "browser_click" => {
            let n = number(true)?.unwrap_or_default();
            host.with_chrome(worktree, async |c| { let what = c.click(n).await?; done(c, format!("点了 {what}")).await }).await
        }
        "browser_type" => {
            let (n, value) = (number(true)?.unwrap_or_default(), text("text")?);
            host.with_chrome(worktree, async |c| { let what = c.fill(n, value).await?; done(c, format!("填好了 {what}")).await }).await
        }
        "browser_key" => {
            let key = text("key")?;
            host.with_chrome(worktree, async |c| { c.press(key).await?; c.settle().await?; done(c, format!("按了 {key}")).await }).await
        }
        "browser_scroll" => {
            let down = match text("direction")? {
                "down" => true,
                "up" => false,
                other => bail!("direction 只能是 down 或 up：{other}"),
            };
            let n = number(false)?;
            host.with_chrome(worktree, async |c| { c.scroll(down, n).await?; done(c, "滚好了，重新读页面看位置".into()).await }).await
        }
        "browser_dialog" => {
            let accept = args["accept"].as_bool().context("要写 accept")?;
            host.with_chrome(worktree, async |c| {
                let d = c.answer_dialog(accept, args["text"].as_str()).await?;
                c.settle().await?;
                done(c, format!("{}“{}”选了{}", page::dialog_name(&d.kind), d.message, if accept { "确定" } else { "取消" })).await
            })
            .await
        }
        "browser_screenshot" => host.with_chrome(worktree, async |c| c.screenshot().await.map(Reply::Picture)).await,
        "browser_problems" => {
            let found = host.with_chrome(worktree, async |c| Ok(c.take_problems())).await?;
            Ok(Reply::Text(if found.is_empty() { "没有新的报错".into() } else { found.join("\n") }))
        }
        other => bail!("没有这个工具：{other}"),
    }
}

/// 启动放在后台做：这次调用等不到，或者执行被停下，都不打断它。
async fn start(host: &Arc<Host>, worktree: &Path, again: bool) -> Result<String> {
    let (background, at) = (host.clone(), worktree.to_path_buf());
    let starting = tokio::spawn(async move { if again { background.restart_service(&at).await } else { background.start_service(&at).await } });
    match tokio::time::timeout(PATIENCE, starting).await {
        Ok(done) => {
            let started = done.context("启动中断了")??;
            Ok(format!("产品服务正在运行：{}{}", started.url, if started.moved { "\n原来的端口被别的程序占了，换了一个，以前的登录状态用不上了" } else { "" }))
        }
        Err(_) => Ok(format!("等了 {} 秒还没启动好，在后台接着启动。过一会再用 service_start 或 service_logs 看", PATIENCE.as_secs())),
    }
}
