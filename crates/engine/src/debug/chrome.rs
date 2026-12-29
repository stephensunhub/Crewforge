//! 一个工作区的浏览器：无界面的 Chrome for Testing，用进程管道控制（Chrome 的调试接口 CDP，消息之间用 0 字节隔开）。
//! 不开调试端口，本机其他程序连不进来；Crewforge 没了管道就断，Chrome 会自己退出。
//!
//! 页面只能打开本工作区服务的地址：每个标签页的网页请求都先拦下来看，点链接、跳转、新标签页都一样。

use super::login::BLANK;
use crate::proc_registry;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::pipe;
use tokio::sync::{broadcast, oneshot, watch};

/// 固定大小：不跟着面板变，否则人拖一下宽度，模型看到的布局就变了
const SIZE: (u32, u32) = (1280, 800);
pub(super) const SIZE_CSS: (f64, f64) = (SIZE.0 as f64, SIZE.1 as f64);
/// 页面的报错最多记几条
const PROBLEMS: usize = 50;
/// 接口请求最多记几条
const CALLS: usize = 200;
const ANSWER: Duration = Duration::from_secs(30);
const GRACE: Duration = Duration::from_secs(3);

/// 页面弹着的框（alert、confirm、prompt、离开确认）。不处理它，页面什么都不回应。
#[derive(Debug, Clone, PartialEq)]
pub struct Dialog {
    pub session: String,
    pub kind: String,
    pub message: String,
}

/// 页面发出的一次接口请求。
#[derive(Debug, Clone)]
pub(super) struct Call {
    pub number: u64,
    pub line: String,
    pub status: i64,
    session: String,
    id: String,
}

/// 上一次读页面得到的编号。
#[derive(Default)]
pub(super) struct Refs {
    pub session: String,
    /// 当时那个文档；换了文档，编号就作废
    pub document: String,
    /// (元素, 给人看的那一行)
    pub lines: Vec<(i64, String)>,
    /// 人操作过，编号作废了
    pub touched: bool,
}

/// 页面画面的一帧，JPEG 的 base64。
#[derive(Clone, Default)]
struct Frame {
    /// 整个进程里一直往上加：浏览器重开后，看画面的一方也不会等错
    number: u64,
    session: String,
    ticket: i64,
    data: Arc<str>,
}

/// Chrome 主动发来的消息（只有页面一类的）。
#[derive(Debug, Clone)]
pub struct Event {
    pub session: String,
    pub method: String,
    pub params: Value,
}

struct Tab {
    /// 给人和模型认的编号，关掉别的也不变
    number: u64,
    session: String,
    /// 标签页的编号，也是它主框架的编号
    target: String,
}

type Answer = std::result::Result<Value, String>;

struct Link {
    writer: tokio::sync::Mutex<pipe::Sender>,
    next: AtomicU64,
    /// None：已经断开，不再收新的请求
    waiting: Mutex<Option<HashMap<u64, oneshot::Sender<Answer>>>>,
    events: broadcast::Sender<Event>,
    /// 打开着的标签页，最后一个是当前的
    tabs: watch::Sender<Vec<Tab>>,
    /// 只许打开这些地址下的页面
    origins: Vec<String>,
    /// 产品的首页
    home: String,
    /// 最近一次被拦下的地址
    blocked: Mutex<Option<String>>,
    /// 下一个标签页的编号
    numbers: AtomicU64,
    dialog: watch::Sender<Option<Dialog>>,
    /// 控制台报错和失败的请求，取走就清掉
    problems: Mutex<VecDeque<String>>,
    /// 还没有结果的请求 → 地址
    requests: Mutex<HashMap<String, String>>,
    frame: watch::Sender<Frame>,
    /// 最近的接口请求（页面自己发的 fetch 和 XHR）
    calls: Mutex<VecDeque<Call>>,
}

pub struct Chrome {
    group: i32,
    link: Arc<Link>,
    pub(super) refs: Mutex<Refs>,
    /// 正在传画面的标签页
    casting: tokio::sync::Mutex<String>,
    profile: PathBuf,
    sites: Vec<String>,
    exited: watch::Receiver<bool>,
}

impl Link {
    async fn send(&self, session: Option<&str>, method: &str, params: Value) -> Result<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let mut message = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            message["sessionId"] = json!(session);
        }
        let (tell, answer) = oneshot::channel();
        self.waiting.lock().unwrap().as_mut().context("浏览器已经关闭")?.insert(id, tell);
        let mut bytes = message.to_string().into_bytes();
        bytes.push(0);
        let sent = self.writer.lock().await.write_all(&bytes).await;
        let got = match sent {
            Ok(()) => tokio::time::timeout(ANSWER, answer).await,
            Err(e) => {
                self.forget(id);
                return Err(e).context("连不上浏览器");
            }
        };
        match got {
            Ok(Ok(Ok(result))) => Ok(result),
            Ok(Ok(Err(why))) => Err(anyhow!("浏览器没有照做（{method}）：{why}")),
            Ok(Err(_)) => bail!("浏览器已经关闭"),
            Err(_) => {
                self.forget(id);
                bail!("浏览器 {} 秒没有回应（{method}）", ANSWER.as_secs())
            }
        }
    }

    fn forget(&self, id: u64) {
        if let Some(waiting) = self.waiting.lock().unwrap().as_mut() {
            waiting.remove(&id);
        }
    }

    fn receive(self: &Arc<Self>, message: Value) {
        if let Some(id) = message["id"].as_u64() {
            let waiting = self.waiting.lock().unwrap().as_mut().and_then(|w| w.remove(&id));
            if let Some(tell) = waiting {
                let answer = match message.get("error") {
                    Some(e) => Err(e["message"].as_str().unwrap_or("没有说明").to_string()),
                    None => Ok(message["result"].clone()),
                };
                // 等的人不等了（超时、被取消），不用管
                let _ = tell.send(answer);
            }
            return;
        }
        let Some(method) = message["method"].as_str() else { return };
        let params = &message["params"];
        let session = message["sessionId"].as_str().unwrap_or_default().to_string();
        match method {
            "Target.attachedToTarget" => {
                let (link, params) = (self.clone(), params.clone());
                tokio::spawn(async move { link.attached(&params).await });
            }
            "Target.detachedFromTarget" => {
                self.tabs.send_modify(|tabs| tabs.retain(|t| params["sessionId"] != t.session.as_str()));
                self.dialog.send_if_modified(|d| d.take_if(|d| params["sessionId"] == d.session.as_str()).is_some());
            }
            "Fetch.requestPaused" => {
                let (link, params, session) = (self.clone(), params.clone(), session.clone());
                tokio::spawn(async move { link.judge(&session, &params).await });
            }
            "Page.screencastFrame" => {
                static NUMBER: AtomicU64 = AtomicU64::new(1);
                let (ticket, data) = (params["sessionId"].as_i64().unwrap_or(0), params["data"].as_str().unwrap_or_default().into());
                self.frame.send_replace(Frame { number: NUMBER.fetch_add(1, Ordering::Relaxed), session, ticket, data });
                return;
            }
            "Page.javascriptDialogOpening" => {
                let text = |name: &str| params[name].as_str().unwrap_or_default().to_string();
                self.dialog.send_replace(Some(Dialog { session: session.clone(), kind: text("type"), message: text("message") }));
            }
            "Page.javascriptDialogClosed" => {
                self.dialog.send_replace(None);
            }
            _ => self.watch_problems(&session, method, params),
        }
        if method.starts_with("Page.") {
            // 没有人在听也正常
            let _ = self.events.send(Event { session, method: method.into(), params: params.clone() });
        }
    }

    fn watch_problems(&self, session: &str, method: &str, params: &Value) {
        let id = || params["requestId"].as_str().unwrap_or_default().to_string();
        let found = match method {
            "Network.requestWillBeSent" => {
                let url = params["request"]["url"].as_str().unwrap_or_default();
                let line = format!("{} {}", params["request"]["method"].as_str().unwrap_or("GET"), url.chars().take(300).collect::<String>());
                self.requests.lock().unwrap().insert(id(), line);
                None
            }
            "Network.responseReceived" => {
                let request = self.requests.lock().unwrap().remove(&id());
                let status = params["response"]["status"].as_i64().unwrap_or(0);
                if let (Some(line), Some("Fetch" | "XHR")) = (&request, params["type"].as_str()) {
                    static NUMBER: AtomicU64 = AtomicU64::new(1);
                    let mut calls = self.calls.lock().unwrap();
                    calls.push_back(Call { number: NUMBER.fetch_add(1, Ordering::Relaxed), line: line.clone(), status, session: session.into(), id: id() });
                    if calls.len() > CALLS {
                        calls.pop_front();
                    }
                }
                request.filter(|r| status >= 400 && !r.ends_with("/favicon.ico")).map(|r| format!("请求返回 {status}：{r}"))
            }
            "Network.loadingFailed" => {
                let request = self.requests.lock().unwrap().remove(&id());
                request.filter(|_| params["canceled"] != true).map(|r| format!("请求失败：{r}（{}）", params["errorText"].as_str().unwrap_or("没有说明")))
            }
            "Runtime.exceptionThrown" => {
                let detail = &params["exceptionDetails"];
                Some(format!("没有处理的错误：{}", detail["exception"]["description"].as_str().or(detail["text"].as_str()).unwrap_or("没有说明")))
            }
            "Runtime.consoleAPICalled" if params["type"] == "error" => {
                let said = params["args"].as_array().into_iter().flatten().map(|a| match &a["value"] {
                    Value::String(text) => text.clone(),
                    Value::Null => a["description"].as_str().unwrap_or("").to_string(),
                    other => other.to_string(),
                });
                Some(format!("控制台报错：{}", said.collect::<Vec<_>>().join(" ")))
            }
            _ => None,
        };
        if let Some(problem) = found {
            let mut all = self.problems.lock().unwrap();
            all.push_back(problem.chars().take(1000).collect());
            if all.len() > PROBLEMS {
                all.pop_front();
            }
        }
    }

    /// 新标签页：先装好拦截和窗口大小，再让它开始加载。
    async fn attached(&self, params: &Value) {
        let (Some(session), target) = (params["sessionId"].as_str(), &params["targetInfo"]) else { return };
        if target["type"] == "page" {
            let setup = async {
                self.send(Some(session), "Fetch.enable", json!({"patterns": [{"resourceType": "Document"}]})).await?;
                for domain in ["Page", "DOM", "Runtime", "Network", "Accessibility"] {
                    self.send(Some(session), &format!("{domain}.enable"), json!({})).await?;
                }
                // 几个标签页都当作在前台，动画和定时器不会变慢
                self.send(Some(session), "Emulation.setFocusEmulationEnabled", json!({"enabled": true})).await?;
                self.send(Some(session), "Emulation.setDeviceMetricsOverride", json!({"width": SIZE.0, "height": SIZE.1, "deviceScaleFactor": 1, "mobile": false})).await
            };
            if setup.await.is_err() {
                // 拦截没装上就不能让它加载。关掉失败说明它已经不在了
                let _ = self.send(None, "Target.closeTarget", json!({"targetId": target["targetId"]})).await;
                return;
            }
        }
        // 标签页可能已经关了，不用管
        let _ = self.send(Some(session), "Runtime.runIfWaitingForDebugger", json!({})).await;
        if target["type"] == "page" {
            let tab = Tab { number: self.numbers.fetch_add(1, Ordering::Relaxed), session: session.into(), target: target["targetId"].as_str().unwrap_or_default().into() };
            self.tabs.send_modify(|tabs| tabs.push(tab));
        }
    }

    /// 顶层页面只放行本工作区的地址；页面里嵌的框架不拦。
    async fn judge(&self, session: &str, params: &Value) {
        let url = params["request"]["url"].as_str().unwrap_or_default();
        // 标签页登记前就可能来请求，所以按“不是已知的子框架”判断：主框架的编号等于标签页的编号
        let frame = params["frameId"].as_str().unwrap_or_default();
        let top = self.tabs.borrow().iter().find(|t| t.session == session).is_none_or(|t| t.target == frame);
        let id = &params["requestId"];
        // 回复失败说明标签页已经关了，不用管
        let blank = self.origins.iter().any(|o| url.strip_prefix(o.as_str()) == Some(BLANK));
        let _ = if blank {
            // 放回登录状态用的空白页，不去打扰产品
            self.send(Some(session), "Fetch.fulfillRequest", json!({"requestId": id, "responseCode": 200, "responseHeaders": [{"name": "Content-Type", "value": "text/html"}], "body": ""})).await
        } else if top && !self.allows(url) {
            *self.blocked.lock().unwrap() = Some(url.to_string());
            self.send(Some(session), "Fetch.failRequest", json!({"requestId": id, "errorReason": "BlockedByClient"})).await
        } else {
            self.send(Some(session), "Fetch.continueRequest", json!({"requestId": id})).await
        };
    }

    fn allows(&self, url: &str) -> bool {
        self.origins.iter().any(|o| same_origin(url, o))
    }

    fn close(&self) {
        // 丢掉发送端，正在等回应的马上得到“已经关闭”
        self.waiting.lock().unwrap().take();
        self.tabs.send_modify(Vec::clear);
    }
}

/// `origin` 形如 `http://127.0.0.1:42000`，后面必须是路径、参数或结束。
fn same_origin(url: &str, origin: &str) -> bool {
    url.strip_prefix(origin).is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#']))
}

/// 地址里的“协议 + 主机 + 端口”。
pub(super) fn origin_of(url: &str) -> &str {
    let host = url.find("://").map_or(0, |i| i + 3);
    url[host..].find(['/', '?', '#']).map_or(url, |i| &url[..host + i])
}

impl Chrome {
    /// `sites` 是能打开的地址，第一个当首页；只许打开和它们同源的页面。
    pub async fn start(program: &Path, profile: &Path, sites: &[String]) -> Result<Self> {
        let home = sites.first().context("没有写能打开哪些地址")?;
        std::fs::create_dir_all(profile).with_context(|| format!("无法创建浏览器数据目录 {}", profile.display()))?;
        let (their_in, our_out) = std::io::pipe().context("无法创建管道")?;
        let (our_in, their_out) = std::io::pipe().context("无法创建管道")?;
        let writer = pipe::Sender::from_owned_fd(OwnedFd::from(our_out)).context("无法使用管道")?;
        let reader = pipe::Receiver::from_owned_fd(OwnedFd::from(our_in)).context("无法使用管道")?;
        let mut cmd = tokio::process::Command::new(program);
        cmd.args(["--headless=new", "--remote-debugging-pipe", "--no-first-run", "--no-default-browser-check", "--disable-background-networking"])
            .args(["--disable-component-update", "--disable-sync", "--disable-breakpad", "--mute-audio"])
            // 不用系统钥匙串，免得弹窗要密码
            .args(["--use-mock-keychain", "--password-store=basic"])
            .arg(format!("--window-size={},{}", SIZE.0, SIZE.1))
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg("about:blank")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        let (from, to) = (their_in.as_raw_fd(), their_out.as_raw_fd());
        // 安全：fork 之后只调用 fcntl、dup2，都是允许在这里用的
        unsafe {
            cmd.pre_exec(move || {
                // Chrome 固定从 3 读、往 4 写。先挪到高位，免得两个编号互相覆盖
                let (a, b) = (libc::fcntl(from, libc::F_DUPFD_CLOEXEC, 10), libc::fcntl(to, libc::F_DUPFD_CLOEXEC, 10));
                if a < 0 || b < 0 || libc::dup2(a, 3) < 0 || libc::dup2(b, 4) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn().with_context(|| format!("无法启动浏览器 {}", program.display()))?;
        // 只留子进程手里的那份，它退出时我们才读得到结束
        drop((their_in, their_out));
        let group = child.id().context("浏览器一启动就结束了")? as i32;
        let Some(registered) = proc_registry::register_started(group as u32) else { bail!("应用正在退出") };
        let link = Arc::new(Link {
            writer: tokio::sync::Mutex::new(writer),
            next: AtomicU64::new(1),
            waiting: Mutex::new(Some(HashMap::new())),
            events: broadcast::channel(256).0,
            tabs: watch::channel(Vec::new()).0,
            origins: sites.iter().map(|s| origin_of(s).to_string()).collect(),
            home: home.to_string(),
            blocked: Mutex::new(None),
            numbers: AtomicU64::new(1),
            dialog: watch::channel(None).0,
            problems: Mutex::default(),
            requests: Mutex::default(),
            frame: watch::channel(Frame::default()).0,
            calls: Mutex::default(),
        });
        let reading = link.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(reader);
            let mut buffer = Vec::new();
            while matches!(reader.read_until(0, &mut buffer).await, Ok(n) if n > 0) {
                if buffer.last() == Some(&0) {
                    buffer.pop();
                }
                // 读不懂的消息跳过：对应的请求会超时报出来
                if let Ok(message) = serde_json::from_slice(&buffer) {
                    reading.receive(message);
                }
                buffer.clear();
            }
            reading.close();
        });
        let (tell, exited) = watch::channel(false);
        let ended = link.clone();
        tokio::spawn(async move {
            // 只关心它结束了，怎么结束的都一样处理
            let _ = child.wait().await;
            proc_registry::stop_group(group, GRACE).await;
            drop(registered);
            ended.close();
            tell.send_replace(true);
        });
        let chrome = Self { group, link, refs: Mutex::default(), casting: Default::default(), profile: profile.into(), sites: sites.to_vec(), exited };
        if let Err(e) = chrome.connect().await {
            chrome.stop().await;
            return Err(e.context("浏览器没有启动成功"));
        }
        // 放不回去就当没登录，不影响使用
        let _ = chrome.put_back_session().await;
        Ok(chrome)
    }

    async fn connect(&self) -> Result<()> {
        self.link.send(None, "Browser.setDownloadBehavior", json!({"behavior": "deny"})).await?;
        // 新开的标签页先停住，装好拦截才加载；已经开着的这一个也会马上报过来
        self.link.send(None, "Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true})).await?;
        let mut tabs = self.link.tabs.subscribe();
        tokio::time::timeout(ANSWER, tabs.wait_for(|tabs| !tabs.is_empty())).await.context("没有等到标签页")?.context("浏览器已经关闭")?;
        Ok(())
    }

    pub fn is_open(&self) -> bool {
        self.link.waiting.lock().unwrap().is_some()
    }

    /// 只在这个地址下能打开页面。
    pub(super) fn origins(&self) -> &[String] {
        &self.link.origins
    }

    pub(super) fn sites(&self) -> &[String] {
        &self.sites
    }

    /// 打开着的标签页：编号、网址、标题，最后一个是当前的。
    pub(super) async fn tabs(&self) -> Vec<(u64, String, String)> {
        let open: Vec<(u64, String)> = self.link.tabs.borrow().iter().map(|t| (t.number, t.target.clone())).collect();
        let mut found = Vec::new();
        for (number, target) in open {
            // 正好在关的跳过
            if let Ok(info) = self.whole("Target.getTargetInfo", json!({"targetId": target})).await {
                let text = |name: &str| info["targetInfo"][name].as_str().unwrap_or_default().to_string();
                found.push((number, text("url"), text("title")));
            }
        }
        found
    }

    /// 换到这个标签页。
    pub(super) fn switch_tab(&self, number: u64) -> Result<()> {
        let mut found = false;
        self.link.tabs.send_modify(|tabs| {
            if let Some(at) = tabs.iter().position(|t| t.number == number) {
                let tab = tabs.remove(at);
                tabs.push(tab);
                found = true;
            }
        });
        if found { Ok(()) } else { bail!("没有标签页 {number}") }
    }

    /// 新开一个标签页并换过去，返回编号。
    pub(super) async fn new_tab(&self) -> Result<u64> {
        let mut tabs = self.link.tabs.subscribe();
        let target = self.whole("Target.createTarget", json!({"url": "about:blank"})).await?["targetId"].as_str().unwrap_or_default().to_string();
        let ready = tokio::time::timeout(ANSWER, tabs.wait_for(|tabs| tabs.iter().any(|t| t.target == target))).await;
        let number = ready.context("新标签页没有打开")?.context("浏览器已经关闭")?.iter().find(|t| t.target == target).map(|t| t.number);
        number.context("新标签页没有打开")
    }

    pub(super) async fn close_tab(&self, number: u64) -> Result<()> {
        let target = {
            let tabs = self.link.tabs.borrow();
            if tabs.len() < 2 {
                bail!("只剩一个标签页，不能关");
            }
            tabs.iter().find(|t| t.number == number).map(|t| t.target.clone()).with_context(|| format!("没有标签页 {number}"))?
        };
        let mut tabs = self.link.tabs.subscribe();
        self.whole("Target.closeTarget", json!({"targetId": target})).await?;
        // 关的时候弹了确认框就由后面的状态说明
        let _ = tokio::time::timeout(GRACE, tabs.wait_for(|tabs| tabs.iter().all(|t| t.number != number))).await;
        Ok(())
    }

    pub(super) fn profile(&self) -> &Path {
        &self.profile
    }

    /// 对整个浏览器的命令，不针对哪个标签页。
    pub(super) async fn whole(&self, method: &str, params: Value) -> Result<Value> {
        self.link.send(None, method, params).await
    }

    /// 在每个标签页里算一个值；不回应的跳过。
    pub(super) async fn each_tab(&self, script: &str, limit: Duration) -> Vec<Value> {
        let sessions: Vec<String> = self.link.tabs.borrow().iter().map(|t| t.session.clone()).collect();
        let mut found = Vec::new();
        for session in sessions {
            let ask = self.link.send(Some(&session), "Runtime.evaluate", json!({"expression": script, "returnByValue": true}));
            if let Ok(Ok(got)) = tokio::time::timeout(limit, ask).await {
                found.push(got["result"]["value"].clone());
            }
        }
        found
    }

    pub(super) fn home(&self) -> &str {
        &self.link.home
    }

    /// 在当前标签页执行一条调试命令。
    pub async fn send(&self, method: &str, params: Value) -> Result<Value> {
        let session = self.link.tabs.borrow().last().map(|t| t.session.clone()).context("没有打开着的标签页")?;
        self.link.send(Some(&session), method, params).await
    }

    /// 同 [`Chrome::send`]，但期间页面弹了框就不等了：有框时页面不会回应，要先处理它。
    pub(super) async fn act(&self, method: &str, params: Value) -> Result<Option<Value>> {
        let mut dialog = self.link.dialog.subscribe();
        tokio::select! {
            done = self.send(method, params) => done.map(Some),
            _ = dialog.wait_for(|d| d.is_some()) => Ok(None),
        }
    }

    pub fn dialog(&self) -> Option<Dialog> {
        self.link.dialog.borrow().clone()
    }

    pub async fn answer_dialog(&self, accept: bool, text: Option<&str>) -> Result<Dialog> {
        let dialog = self.dialog().context("页面上没有弹着的框")?;
        let mut params = json!({"accept": accept});
        if let Some(text) = text {
            params["promptText"] = json!(text);
        }
        self.link.send(Some(&dialog.session), "Page.handleJavaScriptDialog", params).await?;
        Ok(dialog)
    }

    /// 上次取走之后的报错。
    pub fn take_problems(&self) -> Vec<String> {
        self.link.problems.lock().unwrap().drain(..).collect()
    }

    /// 最近的接口请求，地址里含 `contains` 的，新的在后。
    pub(super) fn calls(&self, contains: &str) -> Vec<Call> {
        self.link.calls.lock().unwrap().iter().filter(|c| c.line.contains(contains)).cloned().collect()
    }

    /// 某一次请求返回的内容。换了页面以后可能已经读不到。
    pub(super) async fn call_body(&self, number: u64) -> Result<String> {
        let call = self.link.calls.lock().unwrap().iter().find(|c| c.number == number).cloned().with_context(|| format!("没有请求 {number}，先列出来"))?;
        let got = self.link.send(Some(&call.session), "Network.getResponseBody", json!({"requestId": call.id})).await.context("这次请求的内容已经读不到了，让页面重新请求一次再看")?;
        if got["base64Encoded"] == true {
            bail!("返回的不是文字");
        }
        Ok(got["body"].as_str().unwrap_or_default().to_string())
    }

    pub(super) fn problem_count(&self) -> usize {
        self.link.problems.lock().unwrap().len()
    }

    /// 当前标签页，和一共几个。
    pub(super) fn tab(&self) -> Result<(String, usize)> {
        let tabs = self.link.tabs.borrow();
        Ok((tabs.last().context("没有打开着的标签页")?.session.clone(), tabs.len()))
    }

    /// 比 `after` 新的一帧；画面几秒没变化返回 None。`after` 是 0 表示刚开始看，马上给现在的画面。
    /// 取走一帧才让 Chrome 画下一帧：没人看就不画，看得慢也不积压。
    pub async fn frame(&self, after: u64) -> Result<Option<(u64, Arc<str>)>> {
        let (session, _) = self.tab()?;
        let mut frames = self.link.frame.subscribe();
        let mut after = after;
        {
            let mut casting = self.casting.lock().await;
            if after == 0 || *casting != session {
                after = after.max(frames.borrow().number);
                if !casting.is_empty() {
                    // 那个标签页可能已经关了，不用管
                    let _ = self.link.send(Some(&casting), "Page.stopScreencast", json!({})).await;
                }
                self.link.send(Some(&session), "Page.startScreencast", json!({"format": "jpeg", "quality": 80, "maxWidth": SIZE.0, "maxHeight": SIZE.1})).await?;
                *casting = session.clone();
            }
        }
        let got = tokio::time::timeout(Duration::from_secs(3), frames.wait_for(|f| f.number > after && f.session == session)).await;
        let frame = match got {
            Ok(frame) => frame.context("浏览器已经关闭")?.clone(),
            Err(_) => return Ok(None),
        };
        let link = self.link.clone();
        tokio::spawn(async move {
            // 标签页关了就不用回了
            let _ = link.send(Some(&frame.session), "Page.screencastFrameAck", json!({"sessionId": frame.ticket})).await;
        });
        Ok(Some((frame.number, frame.data)))
    }

    /// 网址和标题；不经过页面，页面卡住或弹着框时也能看。
    pub(super) async fn address_and_title(&self) -> Result<(String, String)> {
        let target = self.link.tabs.borrow().last().map(|t| t.target.clone()).context("没有打开着的标签页")?;
        let info = self.link.send(None, "Target.getTargetInfo", json!({"targetId": target})).await?["targetInfo"].clone();
        let text = |name: &str| info[name].as_str().unwrap_or_default().to_string();
        Ok((text("url"), text("title")))
    }

    pub fn events(&self) -> broadcast::Receiver<Event> {
        self.link.events.subscribe()
    }

    /// 最近一次被拦下的地址，取走就清掉。
    pub fn take_blocked(&self) -> Option<String> {
        self.link.blocked.lock().unwrap().take()
    }

    /// 最近一次被拦下的地址，不清掉：留给模型看。
    pub(super) fn last_blocked(&self) -> Option<String> {
        self.link.blocked.lock().unwrap().clone()
    }

    /// 打开页面，等到加载完；加载时弹了框就先返回。
    pub async fn open(&self, url: &str) -> Result<()> {
        if !self.link.allows(url) {
            bail!("只能打开本工作区的地址 {}，不能打开 {url}", self.link.origins.join("、"));
        }
        let session = self.link.tabs.borrow().last().map(|t| t.session.clone()).context("没有打开着的标签页")?;
        let mut events = self.events();
        let _ = self.take_blocked();
        let Some(went) = self.act("Page.navigate", json!({"url": url})).await? else { return Ok(()) };
        if let Some(why) = went["errorText"].as_str().filter(|w| !w.is_empty()) {
            if let Some(blocked) = self.take_blocked() {
                bail!("页面要跳到别的地址，已经拦下：{blocked}");
            }
            bail!("打不开 {url}：{why}");
        }
        // 同一页里只换 # 后面的部分，不会重新加载
        if went["loaderId"].is_null() {
            return Ok(());
        }
        let loaded = async {
            loop {
                match events.recv().await {
                    Ok(e) if e.session == session && e.method == "Page.loadEventFired" => return Ok(()),
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => bail!("浏览器已经关闭"),
                }
            }
        };
        let mut dialog = self.link.dialog.subscribe();
        tokio::select! {
            done = tokio::time::timeout(ANSWER, loaded) => done.with_context(|| format!("{url} 过了 {} 秒还没加载完", ANSWER.as_secs()))?,
            _ = dialog.wait_for(|d| d.is_some()) => Ok(()),
        }
    }

    /// 先请它正常退出（登录状态才会写完），过一会还在就强制结束。
    pub async fn stop(&self) {
        let mut exited = self.exited.clone();
        if *self.exited.borrow() {
            return;
        }
        // 没存成的，上次存的还在
        let _ = tokio::time::timeout(GRACE, self.keep_session()).await;
        // 关得太快可能来不及回应，看下面有没有退出就行
        let _ = tokio::time::timeout(GRACE, self.link.send(None, "Browser.close", json!({}))).await;
        if tokio::time::timeout(GRACE, exited.wait_for(|done| *done)).await.is_err() {
            proc_registry::stop_group(self.group, GRACE).await;
            // 发送的一方没了也算退出
            let _ = exited.wait_for(|done| *done).await;
        }
    }
}

impl Drop for Chrome {
    fn drop(&mut self) {
        if !*self.exited.borrow() {
            proc_registry::kill_now(self.group);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_origin_counts() {
        let origin = origin_of("http://127.0.0.1:42000/a?b");
        assert_eq!(origin, "http://127.0.0.1:42000");
        assert_eq!(origin_of("http://127.0.0.1:42000"), origin);
        for url in ["http://127.0.0.1:42000", "http://127.0.0.1:42000/x", "http://127.0.0.1:42000?x"] {
            assert!(same_origin(url, origin), "{url}");
        }
        for url in ["http://127.0.0.1:42001/", "http://127.0.0.1:420001/", "http://127.0.0.1:42000@evil.com/", "https://127.0.0.1:42000/", "file:///etc/passwd", "chrome://version"] {
            assert!(!same_origin(url, origin), "{url}");
        }
    }
}
