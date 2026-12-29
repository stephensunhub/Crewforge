//! 一个项目的浏览器：无界面的 Chrome for Testing，用进程管道控制（Chrome 的调试接口 CDP，消息之间用 0 字节隔开）。
//! 不开调试端口，本机其他程序连不进来；Crewforge 没了管道就断，Chrome 会自己退出。
//! 见 docs/design-shared-browser.md。
//!
//! [`Browser`] 是进程，数据和登录大家共用。[`Chrome`] 是其中一个主人的那几个标签页：提出人，或一个工作区里的 AI。
//! 标签页归谁在它出现时就定了：点链接、脚本开的归开它的那一页的主人，新开的归要开的人。
//!
//! 标签页可以是无痕的：写一个名字，同名的共用一份数据，和大家的、和别的名字的都不通。AI 的在这一轮执行结束时
//! 连数据一起关掉，提出人的关完最后一个就清掉。
//!
//! AI 的标签页只能打开它要测的地址：每个网页请求都先拦下来看，点链接、跳转、新标签页都一样。提出人的不限。

use super::Spot;
use super::login::BLANK;
use crate::proc_registry;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::pipe;
use tokio::sync::{broadcast, oneshot, watch};

/// AI 的标签页宽度固定：人拖一下面板宽度，模型看到的布局不能跟着变。
/// 提出人自己的标签页宽高都跟着面板（`Chrome::resize`），画面才能铺满
const SIZE: (u32, u32) = (1280, 800);
/// 看 AI 的标签页时高度跟着面板的比例，最高到这里；宽度不变，响应式布局不会切换
const TALLEST: u32 = 1600;
/// 页面按两倍像素画，高分屏上才清楚；给模型的截图仍是一倍
const SCALE: u32 = 2;
/// 页面的报错最多记几条
const PROBLEMS: usize = 50;
/// 接口请求最多记几条
const CALLS: usize = 200;
const ANSWER: Duration = Duration::from_secs(30);
const GRACE: Duration = Duration::from_secs(3);
/// 提出人自己的标签页归在这个名下（工作区的名字是需求号、对话号，不会重）
pub const PERSON: &str = "me";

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
}

/// 页面画面的一帧，JPEG 的 base64。
#[derive(Clone, Default)]
struct Frame {
    /// 整个进程里一直往上加：浏览器重开后，看画面的一方也不会等错
    number: u64,
    session: String,
    ticket: i64,
    data: Arc<str>,
    /// 这一帧对应的页面大小（CSS 像素），鼠标位置按它换算
    size: (u32, u32),
}

/// Chrome 主动发来的消息（只有页面一类的）。
#[derive(Debug, Clone)]
pub struct Event {
    pub session: String,
    pub method: String,
    pub params: Value,
}

#[derive(Clone)]
struct Tab {
    /// 给人和模型认的编号，关掉别的也不变
    number: u64,
    session: String,
    /// 标签页的编号，也是它主框架的编号
    target: String,
    /// 无痕的名字；普通的是 None
    private: Option<String>,
}

/// 一个打开着的标签页，给界面和模型看。
#[derive(Debug, Clone)]
pub(super) struct Shown {
    pub number: u64,
    pub url: String,
    pub title: String,
    pub private: Option<String>,
    /// 弹着框，要换过去处理
    pub dialog: bool,
}

type Answer = std::result::Result<Value, String>;

/// 和 Chrome 进程的一条连接，几个主人共用。
struct Wire {
    writer: tokio::sync::Mutex<pipe::Sender>,
    next: AtomicU64,
    /// None：已经断开，不再收新的请求
    waiting: Mutex<Option<HashMap<u64, oneshot::Sender<Answer>>>>,
    /// 各主人的那一份。按对象认，不按名字：被停下的那次和重试的那次名字一样
    parts: Mutex<Vec<Weak<Link>>>,
    /// 会话 → 主人
    sessions: Mutex<HashMap<String, Weak<Link>>>,
    /// 标签页 → 主人
    targets: Mutex<HashMap<String, Weak<Link>>>,
    /// 正在给谁新开标签页：新开的没有“谁打开的”，靠它认
    opening: Mutex<Option<Weak<Link>>>,
    /// 新开标签页一个一个来
    one: tokio::sync::Mutex<()>,
    /// 下一个标签页的编号，整个浏览器里不重复
    numbers: AtomicU64,
    /// 页面下载的文件放这里
    downloads: PathBuf,
}

/// 能打开哪里。
#[derive(Default)]
struct Reach {
    /// 清单里的地址，第一个当首页；空是哪里都能去
    sites: Vec<String>,
    origins: Vec<String>,
}

impl Reach {
    fn new(sites: &[String]) -> Self {
        Self { sites: sites.to_vec(), origins: sites.iter().map(|s| origin_of(s).to_string()).collect() }
    }
}

/// 一个主人的标签页和它们发来的消息。
struct Link {
    wire: Arc<Wire>,
    owner: String,
    events: broadcast::Sender<Event>,
    /// 打开着的标签页，最后一个是当前的
    tabs: watch::Sender<Vec<Tab>>,
    /// 无痕的名字 → 它那份数据在 Chrome 里的编号
    privates: Mutex<HashMap<String, String>>,
    reach: RwLock<Reach>,
    /// 页面多大
    size: Mutex<(u32, u32)>,
    /// 选定的视口和深浅色；没选跟着面板、跟着系统
    view: Mutex<View>,
    /// 页面要选文件：(标签页, 那个输入框, 能不能多选)
    chooser: Mutex<Option<(String, i64, bool)>>,
    /// 这一份里最近下载完的文件
    downloads: Mutex<Vec<String>>,
    /// 鼠标最近在哪
    spot: Mutex<Option<Spot>>,
    /// 最近一次被拦下的地址
    blocked: Mutex<Option<String>>,
    /// 弹着的框，每个标签页最多一个
    dialogs: watch::Sender<Vec<Dialog>>,
    /// 控制台报错和失败的请求，取走就清掉
    problems: Mutex<VecDeque<String>>,
    /// 还没有结果的请求 → 地址
    requests: Mutex<HashMap<String, String>>,
    frame: watch::Sender<Frame>,
    /// 最近的接口请求（页面自己发的 fetch 和 XHR）
    calls: Mutex<VecDeque<Call>>,
}

/// 一个项目的浏览器进程。
pub(super) struct Browser {
    group: i32,
    wire: Arc<Wire>,
    /// 提出人的那一份一直在：Chrome 自己开的第一个标签页归他
    person: Arc<Link>,
    profile: PathBuf,
    exited: watch::Receiver<bool>,
}

/// 一个主人的标签页。
pub struct Chrome {
    browser: Arc<Browser>,
    link: Arc<Link>,
    pub(super) refs: Mutex<Refs>,
    /// 正在传画面的标签页和画面大小
    casting: tokio::sync::Mutex<(String, (u32, u32))>,
}

impl Wire {
    fn allow_downloads(&self, context: Option<&str>) -> Value {
        let mut params = json!({"behavior": "allow", "downloadPath": self.downloads});
        if let Some(id) = context {
            params["browserContextId"] = json!(id);
        }
        params
    }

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
            "Target.attachedToTarget" => self.attached(params),
            "Target.detachedFromTarget" => {
                let session = params["sessionId"].as_str().unwrap_or_default();
                let owner = self.sessions.lock().unwrap().remove(session);
                if let Some(link) = owner.and_then(|o| o.upgrade()) {
                    link.detached(session);
                }
            }
            _ => {
                let owner = self.sessions.lock().unwrap().get(&session).cloned();
                if let Some(link) = owner.and_then(|o| o.upgrade()) {
                    link.receive(session, method, params);
                }
            }
        }
    }

    fn person(&self) -> Option<Arc<Link>> {
        self.parts.lock().unwrap().iter().filter_map(Weak::upgrade).find(|l| l.owner == PERSON)
    }

    /// 来了一个标签页：定下归谁，交给它的主人装好再加载。
    fn attached(self: &Arc<Self>, params: &Value) {
        let (Some(session), target) = (params["sessionId"].as_str(), &params["targetInfo"]) else { return };
        let id = target["targetId"].as_str().unwrap_or_default();
        let opener = target["openerId"].as_str().and_then(|o| self.targets.lock().unwrap().get(o).cloned());
        let owner = opener.or_else(|| self.opening.lock().unwrap().clone());
        let owner = match owner {
            Some(link) => link.upgrade(),
            None => self.person(),
        };
        let (wire, session, target) = (self.clone(), session.to_string(), target.clone());
        match owner.filter(|_| target["type"] == "page") {
            Some(link) => {
                self.sessions.lock().unwrap().insert(session.clone(), Arc::downgrade(&link));
                self.targets.lock().unwrap().insert(id.into(), Arc::downgrade(&link));
                tokio::spawn(async move { link.attached(session, &target).await });
            }
            None => {
                tokio::spawn(async move {
                    // 主人已经走了的不留；别的（后台脚本等）放行就行。已经不在了也不用管
                    let _ = if target["type"] == "page" { wire.send(None, "Target.closeTarget", json!({"targetId": target["targetId"]})).await } else { wire.send(Some(&session), "Runtime.runIfWaitingForDebugger", json!({})).await };
                });
            }
        }
    }

    fn close(&self) {
        // 丢掉发送端，正在等回应的马上得到“已经关闭”
        self.waiting.lock().unwrap().take();
        for link in self.parts.lock().unwrap().iter().filter_map(Weak::upgrade) {
            link.tabs.send_modify(Vec::clear);
        }
    }

    fn is_open(&self) -> bool {
        self.waiting.lock().unwrap().is_some()
    }

    /// 清掉这几份无痕数据，里面的标签页一起关。
    fn forget_private(self: &Arc<Self>, ids: Vec<String>) {
        let wire = self.clone();
        // 应用正在退出时没有运行环境，Chrome 跟着退出，无痕的本来就不存盘
        if let Ok(now) = tokio::runtime::Handle::try_current() {
            now.spawn(async move {
                for id in ids {
                    // 浏览器已经关了就没有了
                    let _ = wire.send(None, "Target.disposeBrowserContext", json!({"browserContextId": id})).await;
                }
            });
        }
    }
}

/// 固定的视口：(名字, 宽, 高, 按手机排版)
const DEVICES: [(&str, u32, u32, bool); 3] = [("desktop", 1280, 800, false), ("tablet", 768, 1024, true), ("mobile", 390, 844, true)];

#[derive(Debug, Clone, Default)]
pub(super) struct View {
    /// DEVICES 里的名字
    pub device: Option<&'static str>,
    /// "light"、"dark"
    pub scheme: Option<&'static str>,
}

impl Link {
    fn effective(&self) -> (u32, u32, bool) {
        let device = self.view.lock().unwrap().device;
        match device.and_then(|d| DEVICES.iter().find(|(name, ..)| *name == d)) {
            Some(&(_, width, height, mobile)) => (width, height, mobile),
            None => {
                let (width, height) = *self.size.lock().unwrap();
                (width, height, false)
            }
        }
    }

    fn new(wire: &Arc<Wire>, owner: &str, sites: &[String]) -> Arc<Self> {
        let link = Arc::new(Self {
            wire: wire.clone(),
            owner: owner.into(),
            events: broadcast::channel(256).0,
            tabs: watch::channel(Vec::new()).0,
            privates: Mutex::default(),
            reach: RwLock::new(Reach::new(sites)),
            size: Mutex::new(SIZE),
            view: Mutex::default(),
            chooser: Mutex::default(),
            downloads: Mutex::default(),
            spot: Mutex::default(),
            blocked: Mutex::new(None),
            dialogs: watch::channel(Vec::new()).0,
            problems: Mutex::default(),
            requests: Mutex::default(),
            frame: watch::channel(Frame::default()).0,
            calls: Mutex::default(),
        });
        let mut parts = wire.parts.lock().unwrap();
        parts.retain(|l| l.strong_count() > 0);
        parts.push(Arc::downgrade(&link));
        drop(parts);
        link
    }

    async fn send(&self, session: Option<&str>, method: &str, params: Value) -> Result<Value> {
        self.wire.send(session, method, params).await
    }

    fn detached(&self, session: &str) {
        let mut last = None;
        self.tabs.send_modify(|tabs| {
            if let Some(at) = tabs.iter().position(|t| t.session == session) {
                let gone = tabs.remove(at);
                last = gone.private.filter(|name| tabs.iter().all(|t| t.private.as_ref() != Some(name)));
            }
        });
        // 提出人的和普通浏览器一样，关完最后一个数据就没了；AI 的留到这一轮结束，中途还能再开
        if self.owner == PERSON
            && let Some(id) = last.and_then(|name| self.privates.lock().unwrap().remove(&name))
        {
            self.wire.forget_private(vec![id]);
        }
        self.closed_dialog(session);
    }

    fn closed_dialog(&self, session: &str) {
        self.dialogs.send_modify(|all| all.retain(|d| d.session != session));
    }

    fn receive(self: &Arc<Self>, session: String, method: &str, params: &Value) {
        match method {
            "Fetch.requestPaused" => {
                let (link, params, session) = (self.clone(), params.clone(), session.clone());
                tokio::spawn(async move { link.judge(&session, &params).await });
            }
            "Page.screencastFrame" => {
                static NUMBER: AtomicU64 = AtomicU64::new(1);
                let (ticket, data) = (params["sessionId"].as_i64().unwrap_or(0), params["data"].as_str().unwrap_or_default().into());
                let side = |name: &str| params["metadata"][name].as_f64().unwrap_or(0.0).round() as u32;
                let size = (side("deviceWidth"), side("deviceHeight"));
                self.frame.send_replace(Frame { number: NUMBER.fetch_add(1, Ordering::Relaxed), session, ticket, data, size });
                return;
            }
            "Page.fileChooserOpened" => {
                if let Some(node) = params["backendNodeId"].as_i64() {
                    *self.chooser.lock().unwrap() = Some((session.clone(), node, params["mode"] == "selectMultiple"));
                }
            }
            "Page.downloadWillBegin" => {
                if let (Some(guid), Some(name)) = (params["guid"].as_str(), params["suggestedFilename"].as_str()) {
                    self.requests.lock().unwrap().insert(format!("download:{guid}"), name.into());
                }
            }
            "Page.downloadProgress" if params["state"] == "completed" => {
                let guid = params["guid"].as_str().unwrap_or_default();
                if let Some(name) = self.requests.lock().unwrap().remove(&format!("download:{guid}")) {
                    let path = self.wire.downloads.join(name).display().to_string();
                    self.downloads.lock().unwrap().push(path);
                }
            }
            "Page.javascriptDialogOpening" => {
                let text = |name: &str| params[name].as_str().unwrap_or_default().to_string();
                let dialog = Dialog { session: session.clone(), kind: text("type"), message: text("message") };
                self.dialogs.send_modify(|all| {
                    all.retain(|d| d.session != session);
                    all.push(dialog);
                });
            }
            "Page.javascriptDialogClosed" => {
                self.closed_dialog(&session);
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

    async fn measure(&self, session: &str) -> Result<Value> {
        let (width, height, mobile) = self.effective();
        let scheme = self.view.lock().unwrap().scheme.unwrap_or_default();
        self.send(Some(session), "Emulation.setEmulatedMedia", json!({"features": [{"name": "prefers-color-scheme", "value": scheme}]})).await?;
        self.send(Some(session), "Emulation.setDeviceMetricsOverride", json!({"width": width, "height": height, "deviceScaleFactor": SCALE, "mobile": mobile})).await
    }

    /// 新标签页：先装好拦截和窗口大小，再让它开始加载。
    async fn attached(&self, session: String, target: &Value) {
        let session = session.as_str();
        let setup = async {
            // 拦截装好了才能放行
            self.send(Some(session), "Fetch.enable", json!({"patterns": [{"resourceType": "Document"}]})).await?;
            let rest = async {
                for domain in ["Page", "DOM", "Runtime", "Network", "Accessibility"] {
                    self.send(Some(session), &format!("{domain}.enable"), json!({})).await?;
                }
                // 几个标签页都当作在前台，动画和定时器不会变慢
                self.send(Some(session), "Emulation.setFocusEmulationEnabled", json!({"enabled": true})).await?;
                // 要选文件时无界面模式弹不出框，拦下来由界面或 AI 给
                self.send(Some(session), "Page.setInterceptFileChooserDialog", json!({"enabled": true})).await?;
                self.measure(session).await
            };
            // 页面自己点开的新标签页（target=_blank）放行之前不回应 Page.enable，等它回完再放行就互相等住了。
            // 放行失败说明标签页已经关了，不用管
            let (done, _) = tokio::join!(rest, self.send(Some(session), "Runtime.runIfWaitingForDebugger", json!({})));
            done
        };
        if setup.await.is_err() {
            // 拦截没装上就不能让它加载。关掉失败说明它已经不在了
            let _ = self.send(None, "Target.closeTarget", json!({"targetId": target["targetId"]})).await;
            return;
        }
        // 无痕页里弹出来的也在同一份无痕数据里
        let private = target["browserContextId"].as_str().and_then(|id| self.privates.lock().unwrap().iter().find(|(_, v)| *v == id).map(|(name, _)| name.clone()));
        let tab = Tab { private, number: self.wire.numbers.fetch_add(1, Ordering::Relaxed), session: session.into(), target: target["targetId"].as_str().unwrap_or_default().into() };
        self.tabs.send_modify(|tabs| tabs.push(tab));
    }

    /// 顶层页面只放行能去的地址；页面里嵌的框架不拦。
    async fn judge(&self, session: &str, params: &Value) {
        let url = params["request"]["url"].as_str().unwrap_or_default();
        // 标签页登记前就可能来请求，所以按“不是已知的子框架”判断：主框架的编号等于标签页的编号
        let frame = params["frameId"].as_str().unwrap_or_default();
        let top = self.tabs.borrow().iter().find(|t| t.session == session).is_none_or(|t| t.target == frame);
        let id = &params["requestId"];
        // 回复失败说明标签页已经关了，不用管
        let blank = url.strip_prefix(origin_of(url)) == Some(BLANK) && self.allows(url);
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
        let reach = self.reach.read().unwrap();
        reach.origins.is_empty() || reach.origins.iter().any(|o| same_origin(url, o))
    }

    /// 这个名字的无痕数据，没有就新开一份。
    async fn private(&self, name: &str) -> Result<String> {
        let had = self.privates.lock().unwrap().get(name).cloned();
        if let Some(id) = had {
            return Ok(id);
        }
        // 控制的连接断了就清掉，不会留在 Chrome 里
        let made = self.send(None, "Target.createBrowserContext", json!({"disposeOnDetach": true})).await?;
        let id = made["browserContextId"].as_str().context("浏览器没有开出无痕标签页")?.to_string();
        self.privates.lock().unwrap().insert(name.into(), id.clone());
        self.send(None, "Browser.setDownloadBehavior", self.wire.allow_downloads(Some(&id))).await?;
        Ok(id)
    }

    /// 新开一个标签页并换过去，返回编号。`private` 是无痕的名字。
    /// 另起一个任务做完：要的人中途走了（点了停止），也要等到标签页来了再关掉，不能留下一个没人管的。
    async fn new_tab(self: &Arc<Self>, private: Option<&str>) -> Result<u64> {
        let (tell, made) = tokio::sync::oneshot::channel();
        let (link, private) = (self.clone(), private.map(str::to_string));
        tokio::spawn(async move {
            let opened = link.open_tab(private.as_deref()).await;
            if let Err(Ok((_, target))) = tell.send(opened) {
                // 浏览器已经关了就没有了
                let _ = link.send(None, "Target.closeTarget", json!({"targetId": target})).await;
            }
        });
        made.await.context("新标签页没有打开")?.map(|(number, _)| number)
    }

    async fn open_tab(self: &Arc<Self>, private: Option<&str>) -> Result<(u64, String)> {
        let _one = self.wire.one.lock().await;
        let mut tabs = self.tabs.subscribe();
        *self.wire.opening.lock().unwrap() = Some(Arc::downgrade(self));
        // 中途放弃也要收回，不然之后的标签页会算到它名下
        let _back = Opening(&self.wire);
        let mut params = json!({"url": "about:blank"});
        if let Some(name) = private {
            params["browserContextId"] = json!(self.private(name).await?);
        }
        let target = self.send(None, "Target.createTarget", params).await?["targetId"].as_str().unwrap_or_default().to_string();
        let ready = tokio::time::timeout(ANSWER, tabs.wait_for(|tabs| tabs.iter().any(|t| t.target == target))).await;
        let number = ready.context("新标签页没有打开")?.context("浏览器已经关闭")?.iter().find(|t| t.target == target).map(|t| t.number);
        Ok((number.context("新标签页没有打开")?, target))
    }
}

struct Opening<'a>(&'a Wire);

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        self.0.opening.lock().unwrap().take();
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

impl Browser {
    /// `sites` 是能打开的地址，第一个当首页；只许打开和它们同源的页面。
    pub async fn start(program: &Path, profile: &Path) -> Result<Self> {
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
            // 只靠页面模拟，传过来的画面还是一倍的
            .arg(format!("--force-device-scale-factor={SCALE}"))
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
        let wire = Arc::new(Wire {
            writer: tokio::sync::Mutex::new(writer),
            next: AtomicU64::new(1),
            waiting: Mutex::new(Some(HashMap::new())),
            parts: Mutex::default(),
            sessions: Mutex::default(),
            targets: Mutex::default(),
            opening: Mutex::new(None),
            one: Default::default(),
            downloads: profile.join("downloads"),
            numbers: AtomicU64::new(1),
        });
        let person = Link::new(&wire, PERSON, &[]);
        let reading = wire.clone();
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
        let ended = wire.clone();
        tokio::spawn(async move {
            // 只关心它结束了，怎么结束的都一样处理
            let _ = child.wait().await;
            proc_registry::stop_group(group, GRACE).await;
            drop(registered);
            ended.close();
            tell.send_replace(true);
        });
        let browser = Self { group, wire, person, profile: profile.into(), exited };
        if let Err(e) = browser.connect().await {
            browser.stop().await;
            return Err(e.context("浏览器没有启动成功"));
        }
        Ok(browser)
    }

    async fn connect(&self) -> Result<()> {
        self.wire.send(None, "Browser.setDownloadBehavior", self.wire.allow_downloads(None)).await?;
        // 新开的标签页先停住，装好拦截才加载；已经开着的这一个也会马上报过来
        self.wire.send(None, "Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true})).await?;
        let mut tabs = self.person.tabs.subscribe();
        tokio::time::timeout(ANSWER, tabs.wait_for(|tabs| !tabs.is_empty())).await.context("没有等到标签页")?.context("浏览器已经关闭")?;
        Ok(())
    }

    pub fn is_open(&self) -> bool {
        self.wire.is_open()
    }

    pub fn profile(&self) -> &Path {
        &self.profile
    }

    /// 对整个浏览器的命令，不针对哪个标签页。
    pub async fn whole(&self, method: &str, params: Value) -> Result<Value> {
        self.wire.send(None, method, params).await
    }

    /// 给一个主人开它自己的标签页。`sites` 是它能打开的地址，第一个当首页；提出人的写空，哪里都能去。
    pub async fn open_for(self: &Arc<Self>, owner: &str, sites: &[String]) -> Result<Chrome> {
        let link = if owner == PERSON { self.person.clone() } else { Link::new(&self.wire, owner, sites) };
        if link.tabs.borrow().is_empty() {
            link.new_tab(None).await?;
        }
        Ok(Chrome { browser: self.clone(), link, refs: Mutex::default(), casting: Default::default() })
    }

    /// 先请它正常退出（数据才会写完），过一会还在就强制结束。
    pub async fn stop(&self) {
        let mut exited = self.exited.clone();
        if *self.exited.borrow() {
            return;
        }
        // 关得太快可能来不及回应，看下面有没有退出就行
        let _ = tokio::time::timeout(GRACE, self.whole("Browser.close", json!({}))).await;
        if tokio::time::timeout(GRACE, exited.wait_for(|done| *done)).await.is_err() {
            proc_registry::stop_group(self.group, GRACE).await;
            // 发送的一方没了也算退出
            let _ = exited.wait_for(|done| *done).await;
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        if !*self.exited.borrow() {
            proc_registry::kill_now(self.group);
        }
    }
}

impl Drop for Chrome {
    fn drop(&mut self) {
        // 正常不用了会先 close_all；中途被放弃的（点了停止）在这里关，不然没有人再管得到。提出人的跟着浏览器走
        if self.is_person() || !self.is_open() {
            return;
        }
        let targets: Vec<String> = self.link.tabs.borrow().iter().map(|t| t.target.clone()).collect();
        let link = self.link.clone();
        // 应用正在退出时没有运行环境，Chrome 跟着退出
        if let Ok(now) = tokio::runtime::Handle::try_current() {
            now.spawn(async move {
                for target in targets {
                    // 已经关了的不用管
                    let _ = link.send(None, "Target.closeTarget", json!({"targetId": target})).await;
                }
            });
        }
    }
}

impl Chrome {
    /// 浏览器还在，自己的标签页也还在。
    pub fn is_open(&self) -> bool {
        self.browser.is_open() && !self.link.tabs.borrow().is_empty()
    }

    pub(super) fn is_person(&self) -> bool {
        self.link.owner == PERSON
    }

    /// 只在这些地址下能打开页面；空是不限。
    pub(super) fn origins(&self) -> Vec<String> {
        self.link.reach.read().unwrap().origins.clone()
    }

    pub(super) fn sites(&self) -> Vec<String> {
        self.link.reach.read().unwrap().sites.clone()
    }

    /// 产品换了端口：以后按新的地址拦。
    pub(super) fn set_sites(&self, sites: &[String]) {
        *self.link.reach.write().unwrap() = Reach::new(sites);
    }

    /// 打开着的标签页，最后一个是当前的。
    pub(super) async fn tabs(&self) -> Vec<Shown> {
        let open: Vec<Tab> = self.link.tabs.borrow().clone();
        let mut found = Vec::new();
        for Tab { number, target, private, session, .. } in open {
            // 正好在关的跳过
            if let Ok(info) = self.whole("Target.getTargetInfo", json!({"targetId": target})).await {
                let text = |name: &str| info["targetInfo"][name].as_str().unwrap_or_default().to_string();
                found.push(Shown { number, url: text("url"), title: text("title"), private, dialog: self.link.dialogs.borrow().iter().any(|d| d.session == session) });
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
        self.link.new_tab(None).await
    }

    /// 同上，但是无痕的。
    pub(super) async fn new_private_tab(&self, name: &str) -> Result<u64> {
        self.link.new_tab(Some(name)).await
    }

    /// 关掉自己全部的无痕标签页，数据不留。马上就不算数了，下一轮用同样的名字是新的一份。
    pub(super) fn end_private(&self) {
        let ids: Vec<String> = self.link.privates.lock().unwrap().drain().map(|(_, id)| id).collect();
        if !ids.is_empty() {
            self.link.tabs.send_modify(|tabs| tabs.retain(|t| t.private.is_none()));
            self.link.wire.forget_private(ids);
        }
    }

    /// 关掉自己的全部标签页，不再用了。数据是大家的，不动。
    pub(super) async fn close_all(&self) {
        let targets: Vec<String> = self.link.tabs.borrow().iter().map(|t| t.target.clone()).collect();
        for target in targets {
            // 已经关了的不用管
            let _ = tokio::time::timeout(GRACE, self.whole("Target.closeTarget", json!({"targetId": target}))).await;
        }
        self.end_private();
    }

    pub(super) async fn close_tab(&self, number: u64) -> Result<()> {
        // 和普通浏览器一样能关掉最后一个：先补一个空白的，不然浏览器会退出
        if self.is_person() && self.link.tabs.borrow().len() == 1 {
            self.new_tab().await?;
        }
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

    /// 对整个浏览器的命令，不针对哪个标签页。
    pub(super) async fn whole(&self, method: &str, params: Value) -> Result<Value> {
        self.browser.whole(method, params).await
    }

    /// 在每个标签页里算一个值，无痕的不算；弹着框的、不回应的跳过。
    pub(super) async fn each_tab(&self, script: &str, limit: Duration) -> Vec<Value> {
        let sessions: Vec<String> = {
            let dialogs = self.link.dialogs.borrow();
            self.link.tabs.borrow().iter().filter(|t| t.private.is_none() && dialogs.iter().all(|d| d.session != t.session)).map(|t| t.session.clone()).collect()
        };
        let mut found = Vec::new();
        for session in sessions {
            let ask = self.link.send(Some(&session), "Runtime.evaluate", json!({"expression": script, "returnByValue": true}));
            if let Ok(Ok(got)) = tokio::time::timeout(limit, ask).await {
                found.push(got["result"]["value"].clone());
            }
        }
        found
    }

    /// 产品的首页；提出人的没有。
    pub(super) fn home(&self) -> String {
        self.sites().first().cloned().unwrap_or_default()
    }

    /// 在当前标签页执行一条调试命令。
    pub async fn send(&self, method: &str, params: Value) -> Result<Value> {
        self.link.send(Some(&self.tab()?.0), method, params).await
    }

    /// 同 [`Chrome::send`]，但期间页面弹了框就不等了：有框时页面不会回应，要先处理它。
    pub(super) async fn act(&self, method: &str, params: Value) -> Result<Option<Value>> {
        if method == "Input.dispatchMouseEvent" {
            self.point(params["x"].as_f64().unwrap_or(0.0), params["y"].as_f64().unwrap_or(0.0), params["type"] == "mousePressed");
        }
        let (session, _) = self.tab()?;
        let mut dialogs = self.link.dialogs.subscribe();
        tokio::select! {
            done = self.link.send(Some(&session), method, params) => done.map(Some),
            _ = dialogs.wait_for(|all| all.iter().any(|d| d.session == session)) => Ok(None),
        }
    }

    /// 当前标签页弹着的框。别的标签页的要换过去才能处理，见 [`Shown::dialog`]。
    pub fn dialog(&self) -> Option<Dialog> {
        let session = self.tab().ok()?.0;
        self.link.dialogs.borrow().iter().find(|d| d.session == session).cloned()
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

    pub(super) fn point(&self, x: f64, y: f64, pressed: bool) {
        Spot::record(&self.link.spot, x, y, pressed, None);
    }

    pub fn spot(&self) -> Option<Spot> {
        *self.link.spot.lock().unwrap()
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

    /// 页面现在的大小（CSS 像素）。
    pub(super) fn size(&self) -> (f64, f64) {
        let (width, height, _) = self.link.effective();
        (width.into(), height.into())
    }

    /// 改页面大小，已经开着的和以后开的标签页都用它。
    /// AI 的标签页只取面板的比例。
    pub async fn resize(&self, width: u32, height: u32) -> Result<()> {
        let size = if self.is_person() {
            (width.clamp(320, 2560), height.clamp(240, TALLEST))
        } else {
            let height = u64::from(SIZE.0) * u64::from(height) / u64::from(width.max(1));
            (SIZE.0, height.clamp(SIZE.1.into(), TALLEST.into()) as u32)
        };
        if std::mem::replace(&mut *self.link.size.lock().unwrap(), size) == size || self.link.view.lock().unwrap().device.is_some() {
            return Ok(());
        }
        self.measure_all().await
    }

    async fn measure_all(&self) -> Result<()> {
        let sessions: Vec<String> = self.link.tabs.borrow().iter().map(|t| t.session.clone()).collect();
        for session in sessions {
            // 标签页可能刚关掉，别的照样改
            let _ = self.link.measure(&session).await;
        }
        Ok(())
    }

    /// 换视口和深浅色；"auto" 或别的写法是跟着面板、跟着系统。
    pub async fn set_view(&self, device: Option<&str>, scheme: Option<&str>) -> Result<()> {
        {
            let mut view = self.link.view.lock().unwrap();
            if let Some(device) = device {
                view.device = DEVICES.iter().find(|(name, ..)| *name == device).map(|d| d.0);
            }
            if let Some(scheme) = scheme {
                view.scheme = ["light", "dark"].into_iter().find(|s| *s == scheme);
            }
        }
        self.measure_all().await
    }

    pub(super) fn view(&self) -> (&'static str, &'static str) {
        let view = self.link.view.lock().unwrap();
        (view.device.unwrap_or("auto"), view.scheme.unwrap_or("auto"))
    }

    /// 页面是不是在等文件，能不能多选。
    pub(super) fn chooser(&self) -> Option<bool> {
        let chooser = self.link.chooser.lock().unwrap();
        chooser.as_ref().filter(|c| Some(&c.0) == self.tab().ok().map(|t| t.0).as_ref()).map(|c| c.2)
    }

    /// 把文件交给等着的那个输入框；空的是不选了。
    pub(super) async fn give_files(&self, files: &[String]) -> Result<()> {
        let (session, node, _) = self.link.chooser.lock().unwrap().take().context("页面没有在等文件")?;
        if !files.is_empty() {
            self.link.send(Some(&session), "DOM.setFileInputFiles", json!({"files": files, "backendNodeId": node})).await?;
        }
        Ok(())
    }

    pub(super) fn downloads(&self) -> Vec<String> {
        self.link.downloads.lock().unwrap().clone()
    }

    /// 比 `after` 新的一帧；画面几秒没变化返回 None。`after` 是 0 表示刚开始看，马上给现在的画面。
    /// 取走一帧才让 Chrome 画下一帧：没人看就不画，看得慢也不积压。
    pub async fn frame(&self, after: u64) -> Result<Option<(u64, Arc<str>, (u32, u32))>> {
        let (session, _) = self.tab()?;
        let mut frames = self.link.frame.subscribe();
        let mut after = after;
        {
            let mut casting = self.casting.lock().await;
            let (width, height, _) = self.link.effective();
            let size = (width, height);
            if after == 0 || casting.0 != session || casting.1 != size {
                after = after.max(frames.borrow().number);
                if !casting.0.is_empty() {
                    // 那个标签页可能已经关了，不用管
                    let _ = self.link.send(Some(&casting.0), "Page.stopScreencast", json!({})).await;
                }
                self.link.send(Some(&session), "Page.startScreencast", json!({"format": "jpeg", "quality": 80, "maxWidth": size.0 * SCALE, "maxHeight": size.1 * SCALE})).await?;
                *casting = (session.clone(), size);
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
        Ok(Some((frame.number, frame.data, frame.size)))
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

    /// 沿浏览历史走 `by` 步（-1 后退、1 前进）；那一头没有页面是 false。
    pub(super) async fn history(&self, by: i64) -> Result<bool> {
        let history = self.send("Page.getNavigationHistory", json!({})).await?;
        let at = history["currentIndex"].as_i64().unwrap_or(0) + by;
        let entry = usize::try_from(at).ok().and_then(|i| history["entries"].get(i)).filter(|e| e["url"] != "about:blank");
        let Some(entry) = entry else { return Ok(false) };
        self.act("Page.navigateToHistoryEntry", json!({"entryId": entry["id"]})).await?;
        Ok(true)
    }

    /// 打开页面，等到加载完；加载时弹了框就先返回。
    pub async fn open(&self, url: &str) -> Result<()> {
        if !self.link.allows(url) {
            bail!("只能打开本工作区的地址 {}，不能打开 {url}", self.origins().join("、"));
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
        let mut dialogs = self.link.dialogs.subscribe();
        tokio::select! {
            done = tokio::time::timeout(ANSWER, loaded) => done.with_context(|| format!("{url} 过了 {} 秒还没加载完", ANSWER.as_secs()))?,
            _ = dialogs.wait_for(|all| all.iter().any(|d| d.session == session)) => Ok(()),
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
