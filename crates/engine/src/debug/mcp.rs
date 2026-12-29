//! 给模型用的入口：一个只监听本机的 MCP 服务（Streamable HTTP，每次请求直接回 JSON）。
//!
//! 每次执行开始时发一个凭证，凭它认出是哪个工作区，执行结束就失效。模型看不到、也不能指定工作区。

use super::page::At;
use super::{Host, Hold, PhoneState, ServiceState, key, page};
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

pub const NAME: &str = "crewforge";
/// 这些工具在 Claude Code 里的名字都以它开头
pub const TOOL_PREFIX: &str = "mcp__crewforge__";
/// 一次调用最多等服务启动多久：再久 CLI 可能当成超时。没等到的在后台接着启动
const PATIENCE: Duration = Duration::from_secs(50);
const LOG_LINES: usize = 100;
const BODY_LIMIT: usize = 1 << 20;
/// 接口返回的内容最多给模型看多少字
const BODY_SHOWN: usize = 8000;

const GUIDE: &str = "这些工具操作你这个工作区自己的产品和设备，和别的需求互不影响。改了界面或行为，就用它们实际打开看一遍，再说做完了。\n\
- 数据库等后端可能和别的需求共用，不要清空或批量改数据。测试账号自己在本地产品里注册。\n\
- 编号来自最近一次读到的内容，变了要重新读。核对文字和数字用读的，看布局、颜色时才截图。\n\
- 不要用命令自己另起服务、模拟器或浏览器代替。";
/// 浏览器是大家共用的
const SHARED_GUIDE: &str = "\n- 浏览器整个项目共用，标签页各归各的：你只看得到、只操作自己的。登录是共享的，提出人和别的需求也在用：已经登录的直接用，不要退出、换账号或清数据；产品还没有人登录时，可以登录一个测试账号留给大家用。\n\
- 要登录别的账号、注册新用户、测退出登录或清数据，用无痕标签页：browser_tabs 的 new 写 private，值是你起的名字，如 A。同一个名字的几个标签页共用一份数据，不同名字互不相通，一开始都没有登录。这一轮结束就全部关掉，数据不留。";
const WEB_GUIDE: &str = "\n网页：service_start 启动服务 → browser_open 打开页面 → browser_read 读内容 → 按编号点击、输入 → 再读一遍核对。\n\
- 改完代码：有热更新的直接重读；改了依赖或配置用 service_restart。服务起不来先看它给的日志，缺依赖就自己安装。";
/// 集成测试：产品已经在运行，不归这里启动
const TEST_GUIDE: &str = "\n网页：browser_open 打开页面 → browser_read 读内容 → 按编号点击、输入 → 再读一遍核对。\n\
- 几个账户同时登录、前后台联动时，每个账户开一个不同名字的无痕标签页，用 browser_tabs 来回切。";
const PHONE_GUIDE: &str = "\n手机应用：app_run 编译、装进本工作区的虚拟 iPhone 并打开 → app_read 读界面 → 按编号点、输入 → 再读一遍核对。\n\
- 改完代码要再 app_run 一次才看得到。编译要几十秒到几分钟，先把要改的改完再编译；没编译过先看它给的错误，缺依赖就自己安装。\n\
- 系统弹窗（比如要通知权限）也在 app_read 里，要先处理。";

/// 集成测试：代码不归它改
const TEST_PHONE_GUIDE: &str = "\n手机应用：先 app_run 编译、装进测试专用的虚拟 iPhone 并打开（每次开测都要做一次，不然可能是上次的旧版本；第一次要几分钟，没好就过一会再用它看）→ app_read 读界面 → 按编号点、输入 → 再读一遍核对。\n\
- 编译不过、打不开就是没法继续，不要改代码。系统弹窗（比如要通知权限）也在 app_read 里，要先处理。";

#[derive(Default)]
pub(super) struct Entry {
    port: tokio::sync::OnceCell<u16>,
    /// 凭证 → 工作区，和这次用到哪些：（网页，手机应用）
    tokens: Mutex<HashMap<String, (PathBuf, (bool, bool))>>,
}

/// 一次执行的使用权；丢掉就失效。拿着它时这个工作区不会因为闲置被关。
pub struct Access {
    host: Arc<Host>,
    token: String,
    port: u16,
    /// 这个工作区有哪些工具
    kind: &'static str,
    _hold: Hold,
}

impl Access {
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.port)
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    /// web、app 或 all。有的引擎把工具说明存在各工作区共用的地方，按种类分开才不会互相盖掉。
    pub fn kind(&self) -> &'static str {
        self.kind
    }

    /// 给 Claude Code 的 `--mcp-config`。
    pub fn claude_config(&self) -> String {
        json!({"mcpServers": {NAME: {"type": "http", "url": self.url(), "headers": {"Authorization": format!("Bearer {}", self.token)}}}}).to_string()
    }
}

impl Drop for Access {
    fn drop(&mut self) {
        self.host.entry.tokens.lock().unwrap().remove(&self.token);
    }
}

impl Host {
    /// 这个工作区能给模型用哪些：（网页，手机应用）。项目写了命令，并且人确认过才行；文件写坏了的那一项不给。
    pub async fn ready(&self, worktree: &Path) -> (bool, bool) {
        let web = match key(worktree).ok().and_then(|k| self.records.sites(&k)) {
            // 集成测试：测的是部署好的产品，清单里有网页就行
            Some(sites) => !sites.is_empty(),
            None => self.service_state(worktree).await.is_ok_and(|s| !matches!(s, ServiceState::NotSet | ServiceState::Unconfirmed { .. })),
        };
        let phone = self.phone_state(worktree).is_ok_and(|s| !matches!(s, PhoneState::NotSet | PhoneState::Unconfirmed { .. }));
        (web, phone)
    }

    /// 给一次执行发凭证。
    pub async fn grant(self: &Arc<Self>, worktree: &Path) -> Result<Access> {
        self.grant_for(worktree, (true, true)).await
    }

    /// 同上，只给这次用得到的：（网页，手机应用）。
    pub async fn grant_for(self: &Arc<Self>, worktree: &Path, uses: (bool, bool)) -> Result<Access> {
        let port = *self.entry.port.get_or_try_init(|| listen(self.clone())).await?;
        let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        let hold = self.hold(worktree)?;
        let kind = match self.ready(worktree).await {
            _ if self.is_testing(worktree)? => match uses {
                (_, false) => "test",
                (false, true) => "testapp",
                (true, true) => "testall",
            },
            (true, false) => "web",
            (false, true) => "app",
            _ => "all",
        };
        self.entry.tokens.lock().unwrap().insert(token.clone(), (worktree.into(), uses));
        Ok(Access { host: self.clone(), token, port, kind, _hold: hold })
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
    let token = request.headers().get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or_default().to_string();
    // 不主动推消息，也没有会话要关
    if request.method() != Method::POST {
        return plain(StatusCode::METHOD_NOT_ALLOWED);
    }
    let Ok(body) = Limited::new(request.into_body(), BODY_LIMIT).collect().await else { return plain(StatusCode::PAYLOAD_TOO_LARGE) };
    // 读完请求再拒绝：没读完就关，对方收到的可能是“连接被重置”，看不到原因
    let Some((worktree, uses)) = host.entry.tokens.lock().unwrap().get(&token).cloned() else { return plain(StatusCode::UNAUTHORIZED) };
    let Ok(message) = serde_json::from_slice::<Value>(&body.to_bytes()) else { return plain(StatusCode::BAD_REQUEST) };
    // 没有编号的是通知，不用回
    let Some(id) = message.get("id").filter(|id| !id.is_null()) else { return plain(StatusCode::ACCEPTED) };
    let params = &message["params"];
    let ready = host.ready(&worktree).await;
    let (web, phone) = (ready.0 && uses.0, ready.1 && uses.1);
    let testing = host.is_testing(&worktree).unwrap_or(false);
    let outcome = match message["method"].as_str().unwrap_or_default() {
        "initialize" => json!({"result": {
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-03-26"),
            "capabilities": {"tools": {}}, "serverInfo": {"name": NAME, "version": env!("CARGO_PKG_VERSION")}, "instructions": format!("{GUIDE}{}{}{}", if web { SHARED_GUIDE } else { "" }, if testing && web { TEST_GUIDE } else if web { WEB_GUIDE } else { "" }, if testing && phone { TEST_PHONE_GUIDE } else if phone { PHONE_GUIDE } else { "" }),
        }}),
        "ping" => json!({"result": {}}),
        "tools/list" => json!({"result": {"tools": tools().into_iter().filter(|t| match t["name"].as_str().unwrap_or_default() {
            name if name.starts_with("app_") => phone,
            name if name.starts_with("service_") => web && !testing,
            _ => web,
        }).collect::<Vec<_>>()}}),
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
        tool("browser_back", "后退一页，和浏览器的后退按钮一样", json!({}), &[]),
        tool("browser_read", "读当前页面：一行一项，每项都有编号，可以按编号操作", json!({}), &[]),
        tool("browser_click", "点击一项；画布、图表里没有编号的，写截图上的位置 x、y", json!({"ref": number, "x": {"type": "number"}, "y": {"type": "number"}}), &[]),
        tool("browser_hover", "把鼠标停在一项或一个位置上，不点", json!({"ref": number, "x": {"type": "number"}, "y": {"type": "number"}}), &[]),
        tool("browser_drag", "按住从一处拖到另一处，写截图上的位置", json!({"x": {"type": "number"}, "y": {"type": "number"}, "x2": {"type": "number"}, "y2": {"type": "number"}}), &["x", "y", "x2", "y2"]),
        tool("browser_requests", "看页面自己发出的接口请求：不写 body 时列出最近的，写了就看那一条返回的内容", json!({"contains": {"type": "string", "description": "只列地址里含这段字的"}, "body": {"type": "integer", "description": "列表里的编号"}}), &[]),
        tool("browser_type", "把输入框的内容换成 text；下拉框是选中名字为 text 的那一项", json!({"ref": number, "text": {"type": "string"}}), &["ref", "text"]),
        tool("browser_key", "按键，作用在光标所在处", json!({"key": {"type": "string", "description": "如 Enter、Escape、ArrowDown、Shift+Tab、Meta+a"}}), &["key"]),
        tool("browser_scroll", "滚动大半屏", json!({"direction": {"type": "string", "enum": ["down", "up"]}, "ref": {"type": "integer", "description": "要滚的是页面里带滚动条的区域时，写其中一项的编号"}}), &["direction"]),
        tool("browser_dialog", "处理页面弹出的提示框、确认框、输入框", json!({"accept": {"type": "boolean", "description": "true 是确定，false 是取消"}, "text": {"type": "string", "description": "输入框要填的内容"}}), &["accept"]),
        tool("browser_tabs", "标签页：list 列出，new 新开（可带 url），switch 换到某个，close 关掉某个", json!({"action": {"type": "string", "enum": ["list", "new", "switch", "close"]}, "tab": {"type": "integer", "description": "标签页编号，switch 和 close 要写"}, "url": {"type": "string", "description": "new 时打开的路径或地址"}, "private": {"type": "string", "description": "new 时写一个名字（如 A）就开成无痕的：同名的共用一份数据，和共享的登录、别的名字都不通"}}), &["action"]),
        tool("browser_viewport", "换视口和深浅色，看不同屏幕上的样子；不写的不变", json!({"device": {"type": "string", "enum": ["auto", "desktop", "tablet", "mobile"], "description": "desktop 1280×800、tablet 768×1024、mobile 390×844，auto 恢复默认"}, "scheme": {"type": "string", "enum": ["auto", "light", "dark"]}}), &[]),
        tool("browser_upload", "给上传文件的输入框选文件，只能用本工作区里的", json!({"ref": number, "files": {"type": "array", "items": {"type": "string"}, "description": "相对工作区的路径"}}), &["ref", "files"]),
        tool("browser_screenshot", "截当前看得见的画面，用来看布局、颜色和画布", json!({}), &[]),
        tool("browser_problems", "看上次查看以后的控制台报错和失败的请求", json!({}), &[]),
        tool("app_run", "编译手机应用，装进本工作区的虚拟 iPhone 并打开；已经开着就换成新编译的。没编译过时返回输出", json!({}), &[]),
        tool("app_read", "读手机当前界面：一行一项，每项都有编号，可以按编号操作", json!({}), &[]),
        tool("app_tap", "点一项；读不到的东西看截图按坐标点", json!({"ref": {"type": "integer", "description": "app_read 给的编号"}, "x": {"type": "number", "description": "横坐标，和截图上的位置不同：先除以 1.5"}, "y": {"type": "number"}}), &[]),
        tool("app_type", "把输入框的内容换成 text", json!({"ref": {"type": "integer", "description": "app_read 给的编号"}, "text": {"type": "string"}}), &["ref", "text"]),
        tool("app_scroll", "滚动半屏，direction 是想看哪边的内容", json!({"direction": {"type": "string", "enum": ["down", "up", "left", "right"]}, "ref": {"type": "integer", "description": "只滚某个区域时，写其中一项的编号"}}), &["direction"]),
        tool("app_home", "回到手机桌面", json!({}), &[]),
        tool("app_screenshot", "截手机屏幕，用来看布局和颜色", json!({}), &[]),
        tool("app_logs", "看编译输出和应用最近的日志", json!({}), &[]),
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
            v => Ok(Some(v.as_u64().or_else(|| v.as_str()?.trim().parse().ok()).context("ref 要写最近一次读到的编号")? as usize)),
        }
    };
    let place = || -> Result<At> {
        match (number(false)?, args["x"].as_f64(), args["y"].as_f64()) {
            (Some(n), ..) => Ok(At::Item(n)),
            (None, Some(x), Some(y)) => Ok(At::Point(x, y)),
            _ => bail!("写编号 ref，或截图上的位置 x 和 y"),
        }
    };
    let text = |name: &str| args[name].as_str().with_context(|| format!("要写 {name}"));
    if name.starts_with("app_") && !matches!(name, "app_run" | "app_logs") {
        // 还在编译或开机就等一会，省得模型一遍遍来问；太久的由下面说明还在做什么
        let began = std::time::Instant::now();
        while matches!(host.phone_state(worktree)?, PhoneState::Working { .. }) && began.elapsed() < PATIENCE {
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }
    // 操作之后说明做了什么、页面现在怎么样
    let done = async |c: &super::Chrome, what: String| Ok(Reply::Text(format!("{what}\n{}", c.state().await?)));
    match name {
        "app_run" => run_app(host, worktree).await.map(Reply::Text),
        "app_read" => host.with_phone(worktree, async |h| h.read().await.map(Reply::Text)).await,
        "app_tap" => {
            let at = (args["x"].as_f64(), args["y"].as_f64());
            let n = number(false)?;
            host.with_phone(worktree, async |h| {
                let what = match (n, at) {
                    (Some(n), _) => h.tap(n).await?,
                    (None, (Some(x), Some(y))) => {
                        h.tap_at(x, y).await?;
                        format!("({x}, {y})")
                    }
                    _ => bail!("写编号 ref，或坐标 x 和 y"),
                };
                Ok(Reply::Text(format!("点了 {what}\n{}", h.state().await?)))
            })
            .await
        }
        "app_type" => {
            let (n, value) = (number(true)?.unwrap_or_default(), text("text")?);
            host.with_phone(worktree, async |h| { let what = h.fill(n, value).await?; Ok(Reply::Text(format!("填好了 {what}\n{}", h.state().await?))) }).await
        }
        "app_scroll" => {
            let (way, n) = (text("direction")?, number(false)?);
            host.with_phone(worktree, async |h| { h.scroll(way, n).await?; Ok(Reply::Text(format!("滚好了，重新读看内容\n{}", h.state().await?))) }).await
        }
        "app_home" => host.with_phone(worktree, async |h| { h.home().await?; Ok(Reply::Text(h.state().await?)) }).await,
        "app_screenshot" => host.with_phone(worktree, async |h| h.screenshot().await.map(Reply::Picture)).await,
        "app_logs" => {
            let state = match host.phone_state(worktree)? {
                PhoneState::NotSet => "项目里没有编译命令".into(),
                PhoneState::Unconfirmed { command } => format!("编译命令改过，要提出人在 Crewforge 里重新确认才能运行：{command}"),
                PhoneState::Off => "没有打开".into(),
                PhoneState::Working { step } => format!("正在{step}"),
                PhoneState::Running => "正在运行".into(),
                PhoneState::Failed { .. } => "上次没有成功".into(),
            };
            Ok(Reply::Text(format!("状态：{state}\n\n{}", host.phone_log(worktree, LOG_LINES).await?)))
        }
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
        "browser_back" => {
            host.with_chrome(worktree, async |c| {
                c.ensure_no_dialog()?;
                if !c.history(-1).await? {
                    bail!("前面没有页面了");
                }
                c.settle().await?;
                done(c, "已后退".into()).await
            })
            .await
        }
        "browser_read" => host.with_chrome(worktree, async |c| c.read().await.map(Reply::Text)).await,
        "browser_click" => {
            let at = place()?;
            host.with_chrome(worktree, async |c| {
                let what = match at {
                    At::Item(n) => c.click(n).await?,
                    At::Point(x, y) => {
                        c.click_at(x, y).await?;
                        format!("({x}, {y})")
                    }
                };
                done(c, format!("点了 {what}")).await
            })
            .await
        }
        "browser_hover" => {
            let at = place()?;
            host.with_chrome(worktree, async |c| { let what = c.hover(at).await?; done(c, format!("停在 {what}")).await }).await
        }
        "browser_drag" => {
            let point = |x: &str, y: &str| Ok::<_, anyhow::Error>(At::Point(args[x].as_f64().with_context(|| format!("要写 {x}"))?, args[y].as_f64().with_context(|| format!("要写 {y}"))?));
            let (from, to) = (point("x", "y")?, point("x2", "y2")?);
            host.with_chrome(worktree, async |c| { c.drag(from, to).await?; done(c, "拖好了".into()).await }).await
        }
        "browser_requests" => {
            let contains = args["contains"].as_str().unwrap_or_default();
            let body = args["body"].as_u64();
            host.with_chrome(worktree, async |c| {
                if let Some(number) = body {
                    let text = c.call_body(number).await?;
                    let long = text.chars().count() > BODY_SHOWN;
                    return Ok(Reply::Text(if long { format!("{}\n（太长，只列了前 {BODY_SHOWN} 字）", text.chars().take(BODY_SHOWN).collect::<String>()) } else { text }));
                }
                let calls = c.calls(contains);
                let from = calls.len().saturating_sub(40);
                Ok(Reply::Text(if calls.is_empty() { "没有这样的请求".into() } else { calls[from..].iter().map(|k| format!("[{}] {} {}", k.number, k.status, k.line)).collect::<Vec<_>>().join("\n") }))
            })
            .await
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
        "browser_tabs" => {
            let tab = || args["tab"].as_u64().or_else(|| args["tab"].as_str()?.trim().parse().ok()).context("要写标签页编号 tab");
            host.with_chrome(worktree, async |c| {
                let what = match text("action")? {
                    "list" => {
                        let tabs = c.tabs().await;
                        let current = tabs.last().map_or(0, |t| t.number);
                        return Ok(Reply::Text(tabs.iter().map(|t| format!("[{}] {}　{}{}{}{}", t.number, t.title, t.url, t.private.as_ref().map(|p| format!("　无痕 {p}")).unwrap_or_default(), if t.dialog { "　弹着框，换过去处理" } else { "" }, if t.number == current { "　← 现在" } else { "" })).collect::<Vec<_>>().join("\n")));
                    }
                    "new" => {
                        let private = args["private"].as_str().map(str::trim).filter(|p| !p.is_empty());
                        let number = match private {
                            Some(name) => c.new_private_tab(name).await?,
                            None => c.new_tab().await?,
                        };
                        c.open(&c.address(args["url"].as_str().unwrap_or_default())).await?;
                        format!("新开了 {number} 号{}", private.map(|p| format!("（无痕 {p}）")).unwrap_or_default())
                    }
                    "switch" => {
                        let number = tab()?;
                        c.switch_tab(number)?;
                        format!("换到了 {number} 号")
                    }
                    "close" => {
                        let number = tab()?;
                        c.close_tab(number).await?;
                        format!("关掉了 {number} 号")
                    }
                    other => bail!("action 只能是 list、new、switch、close：{other}"),
                };
                c.settle().await?;
                done(c, what).await
            })
            .await
        }
        "browser_viewport" => host.with_chrome(worktree, async |c| {
            c.set_view(args["device"].as_str(), args["scheme"].as_str()).await?;
            c.settle().await?;
            done(c, "换好了".into()).await
        })
        .await,
        "browser_upload" => {
            let n = number(true)?.unwrap_or_default();
            let root = std::fs::canonicalize(worktree)?;
            let mut files = Vec::new();
            for file in args["files"].as_array().context("要写 files")? {
                let path = root.join(file.as_str().context("files 里写路径")?);
                let path = std::fs::canonicalize(&path).with_context(|| format!("没有这个文件：{}", path.display()))?;
                // 页面会把内容传出去，工作区外面的不给
                anyhow::ensure!(path.starts_with(&root), "只能用本工作区里的文件：{}", path.display());
                files.push(path.display().to_string());
            }
            host.with_chrome(worktree, async |c| {
                c.upload(n, &files).await?;
                c.settle().await?;
                done(c, format!("选好了 {} 个文件", files.len())).await
            })
            .await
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

/// 同 [`start`]：编译放在后台做。
async fn run_app(host: &Arc<Host>, worktree: &Path) -> Result<String> {
    if let PhoneState::Working { step } = host.phone_state(worktree)? {
        // 已经在做，不排第二次
        tokio::time::sleep(Duration::from_secs(20)).await;
        if matches!(host.phone_state(worktree)?, PhoneState::Working { .. }) {
            return Ok(format!("还在{step}，过一会再用 app_run 或 app_logs 看"));
        }
        return finished(host, worktree);
    }
    let (background, at) = (host.clone(), worktree.to_path_buf());
    let running = tokio::spawn(async move { background.run_app(&at).await });
    match tokio::time::timeout(PATIENCE, running).await {
        Ok(done) => {
            done.context("运行中断了")??;
            finished(host, worktree)
        }
        Err(_) => Ok(format!("等了 {} 秒还没好，在后台接着做。过一会再用 app_run 看", PATIENCE.as_secs())),
    }
}

fn finished(host: &Host, worktree: &Path) -> Result<String> {
    match host.phone_state(worktree)? {
        PhoneState::Running => Ok("应用已经在虚拟 iPhone 上打开，用 app_read 看".into()),
        PhoneState::Failed { why } => bail!("{why}"),
        _ => bail!("应用没有打开，再试一次"),
    }
}
