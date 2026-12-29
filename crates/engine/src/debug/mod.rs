//! 调试环境：每个工作区一个产品服务，由 Crewforge 启动、分配端口、回收；每个项目一个浏览器，大家共用。
//! 见 docs/design-workspace-debug.md、docs/design-shared-browser.md。
//!
//! 只管进程和本机记录，不懂需求和对话：工作区按目录认（`worktrees/<项目>/<工作区>`）。

mod chrome;
mod config;
mod login;
mod mcp;
mod person;
mod phone;
mod page;
mod service;

pub use chrome::{Chrome, Dialog, Event, PERSON};
pub use config::{FILE, MOBILE_FILE, Manifest, Mobile};
pub use mcp::{Access, NAME as MCP_NAME, TOOL_PREFIX};
pub use phone::{PhoneOverview, PhoneState, Picture, Touch};
pub use person::{Go, Input, Other, Overview, PageState};

use anyhow::{Context, Result, bail};
use chrome::Browser;
use config::Records;
use login::{Kept, Products};
use serde::Serialize;
use service::{Service, Shown};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// 同时开着几个项目的浏览器
const MAX_BROWSERS: usize = 3;
/// 没人用多久后关掉
const IDLE: Duration = Duration::from_secs(600);
/// 多久没来取画面就算没人看了
const WATCHING: Duration = Duration::from_secs(10);
const CHROME: &str = "tools/chrome-for-testing/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing";
const PROFILES: &str = "browser";
/// 要删的浏览器数据先改成这个开头
const GONE: &str = ".gone-";
/// 项目共用的那份浏览器数据
const SHARED: &str = "shared";

/// 最近一次鼠标或手指在哪：画面上看不出 AI 点了哪里，由界面另外画。
/// `n` 是按下过几次；`to` 是滑动的终点。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Spot {
    pub n: u64,
    pub x: f64,
    pub y: f64,
    pub to: Option<(f64, f64)>,
}

impl Spot {
    fn record(at: &Mutex<Option<Spot>>, x: f64, y: f64, pressed: bool, to: Option<(f64, f64)>) {
        let mut at = at.lock().unwrap();
        *at = Some(Spot { n: at.map_or(0, |s| s.n) + u64::from(pressed), x, y, to });
    }
}

/// 产品服务现在怎么样。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ServiceState {
    /// 项目里没有 `dev-service.json`
    NotSet,
    /// 命令没有确认过，或确认后又变了
    Unconfirmed { command: String },
    Stopped,
    Starting,
    Running { url: String },
    /// 没启动成功
    Failed { why: String },
    /// 启动后自己退出了
    Exited { how: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Started {
    pub url: String,
    /// 原来的端口被别的程序占了，换了一个：以前的登录状态用不上了
    pub moved: bool,
}

#[derive(Default)]
struct Live {
    service: Option<Service>,
    /// 它在项目的浏览器里自己的标签页
    chrome: Option<Arc<Chrome>>,
    /// 工作区已经删了，不能再启动
    gone: bool,
}

struct Space {
    /// 启动和停止一个一个来
    live: tokio::sync::Mutex<Live>,
    /// 正在用它的执行和页面有几个
    holds: AtomicUsize,
    used: Mutex<Instant>,
    starting: AtomicBool,
    /// 下面几项不用等 `live`：正在启动或操作时也能看、人也能操作
    service: Mutex<Option<Shown>>,
    failed: Mutex<Option<String>>,
    chrome: Mutex<Option<Arc<Chrome>>>,
    /// 人最近一次操作页面、最近一次看画面
    person: Mutex<Option<Instant>>,
    watched: Mutex<Option<Instant>>,
    phone: phone::Phone,
    /// 每要求停一次加一：正在等服务启动的看到变化就放弃
    stops: tokio::sync::watch::Sender<u64>,
}

/// 启动结束或被取消时，“启动中”都要收回。
struct Starting<'a>(&'a AtomicBool);

impl Drop for Starting<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Space {
    fn ask_to_stop(&self) {
        self.stops.send_modify(|n| *n += 1);
    }

    fn touch(&self) {
        *self.used.lock().unwrap() = Instant::now();
    }

    fn watch(&self) {
        *self.watched.lock().unwrap() = Some(Instant::now());
    }

    fn idle_for(&self) -> Option<Duration> {
        // 有人正看着画面也算在用
        let watched = self.watched.lock().unwrap().is_some_and(|at| at.elapsed() < WATCHING);
        (self.holds.load(Ordering::SeqCst) == 0 && !watched).then(|| self.used.lock().unwrap().elapsed())
    }
}

/// 拿着它，这个工作区的服务、标签页和项目的浏览器就不会因为闲置被关。
pub struct Hold(Arc<Space>);

impl Drop for Hold {
    fn drop(&mut self) {
        self.0.touch();
        if self.0.holds.fetch_sub(1, Ordering::SeqCst) == 1
            && let Some(chrome) = self.0.chrome.lock().unwrap().clone()
        {
            // 这一轮结束了，普通的标签页留着给人看，无痕的不留
            chrome.end_private();
        }
    }
}

pub struct Host {
    root: PathBuf,
    records: Records,
    spaces: Mutex<HashMap<String, Arc<Space>>>,
    /// 项目 → 它的浏览器
    browsers: Mutex<HashMap<String, Arc<Shared>>>,
    /// 数开着几个和再开一个要连着做
    opening: tokio::sync::Mutex<()>,
    entry: mcp::Entry,
    phones: phone::Phones,
    /// 提出人的手机应用从哪里编译：他没有自己的工作区，用项目主目录
    sources: Mutex<HashMap<String, PathBuf>>,
}

/// 一个项目的浏览器；没开着是 None。
#[derive(Default)]
struct Shared(tokio::sync::Mutex<Option<Arc<Browser>>>);

/// 工作区的编号：`<项目>/<工作区>`。
fn key(worktree: &Path) -> Result<String> {
    let mut parts = worktree.components().rev().filter_map(|c| c.as_os_str().to_str());
    let (Some(name), Some(project)) = (parts.next(), parts.next()) else { bail!("无效的工作区路径 {}", worktree.display()) };
    Ok(format!("{project}/{name}"))
}

fn project_of(key: &str) -> &str {
    key.split('/').next().unwrap_or(key)
}

/// 主人在项目里的名字：工作区的名字，或 [`PERSON`]。
fn owner_of(key: &str) -> &str {
    key.split('/').nth(1).unwrap_or(key)
}

fn is_person(key: &str) -> bool {
    owner_of(key) == PERSON
}

/// 这个应用数据目录的调试环境；整个进程共用一份。
pub fn host(root: &Path) -> Result<Arc<Host>> {
    host_on(root, config::PORTS, "/usr/bin/xcrun".into())
}

fn host_on(root: &Path, ports: std::ops::RangeInclusive<u16>, xcrun: PathBuf) -> Result<Arc<Host>> {
    static HOSTS: LazyLock<Mutex<HashMap<PathBuf, Arc<Host>>>> = LazyLock::new(Default::default);
    let mut hosts = HOSTS.lock().unwrap();
    if let Some(host) = hosts.get(root) {
        return Ok(host.clone());
    }
    let host = Arc::new(Host { root: root.into(), records: Records::open(root, ports)?, spaces: Default::default(), browsers: Default::default(), opening: Default::default(), entry: Default::default(), phones: phone::Phones::new(root, xcrun), sources: Default::default() });
    // 没搬成、没清掉不影响使用，下次再试
    let _ = host.settle_profiles();
    hosts.insert(root.into(), host.clone());
    Ok(host)
}

/// 工作区要删了或用不上了：停掉服务，关掉它的标签页，忘掉端口。项目共用的浏览器数据不动。没用过调试环境的什么都不做。
pub async fn release(root: &Path, worktree: &Path) -> Result<()> {
    host(root)?.release(&key(worktree)?).await
}

/// 项目从 Crewforge 移除：它所有工作区的都清掉，确认过的命令也忘掉。`worktrees` 是这个项目放工作区的目录。
pub async fn release_project(root: &Path, worktrees: &Path) -> Result<()> {
    let host = host(root)?;
    let project = worktrees.file_name().and_then(|n| n.to_str()).context("无效的工作区路径")?;
    let mut keys = host.records.keys();
    keys.extend(host.spaces.lock().unwrap().keys().cloned());
    // 哪一步没成都接着清别的（登录数据和确认过的命令不能留下），最后报第一个
    let mut released = Ok(());
    for key in keys.iter().filter(|k| project_of(k) == project) {
        released = released.and(host.release(key).await);
    }
    let gone = host.drop_browser(project).await;
    host.records.forget_project(project)?;
    released.and(gone)
}

impl Host {
    /// 人确认了这个项目的启动方式：之后哪个工作区里的命令和它不一样就不运行。
    pub fn confirm(&self, worktree: &Path, manifest: &Manifest) -> Result<()> {
        self.records.confirm(project_of(&key(worktree)?), manifest)
    }

    /// 人在界面上看着这条命令点了确认。点的时候文件又变了就不算。
    pub fn confirm_shown(&self, worktree: &Path, command: &str) -> Result<()> {
        let manifest = Manifest::load(worktree)?.with_context(|| format!("工作区里没有 {FILE} 了"))?;
        if manifest.command != command {
            bail!("启动命令刚刚又变了，看过新的再确认：{}", manifest.command);
        }
        self.confirm(worktree, &manifest)
    }

    /// 集成测试：测的是已经部署好的产品，AI 能打开这几个地址，第一个当首页。
    pub fn set_sites(&self, worktree: &Path, sites: &[String]) -> Result<()> {
        self.records.set_sites(&key(worktree)?, sites)
    }

    fn is_testing(&self, worktree: &Path) -> Result<bool> {
        Ok(self.records.sites(&key(worktree)?).is_some())
    }

    /// 这个工作区用的启动方式。工作区里还没有这份文件（建得早，主分支后来才加）就用确认过的。
    fn manifest(&self, key: &str, worktree: &Path) -> Result<Option<Manifest>> {
        Ok(Manifest::load(worktree)?.or_else(|| self.records.confirmed(project_of(key))))
    }

    pub fn hold(&self, worktree: &Path) -> Result<Hold> {
        let space = self.space(&key(worktree)?);
        space.holds.fetch_add(1, Ordering::SeqCst);
        Ok(Hold(space))
    }

    pub async fn service_state(&self, worktree: &Path) -> Result<ServiceState> {
        let key = key(worktree)?;
        // 提出人自己的标签页不跟着哪个产品
        if is_person(&key) {
            return Ok(ServiceState::NotSet);
        }
        if let Some(sites) = self.records.sites(&key) {
            return Ok(ServiceState::Running { url: sites.first().cloned().unwrap_or_default() });
        }
        let space = self.spaces.lock().unwrap().get(&key).cloned();
        if let Some(space) = &space {
            if space.starting.load(Ordering::SeqCst) {
                return Ok(ServiceState::Starting);
            }
            if space.failed.lock().unwrap().is_none()
                && let Some(service) = space.service.lock().unwrap().as_ref()
            {
                return Ok(match service.exit() {
                    None => ServiceState::Running { url: service.url.clone() },
                    Some(how) => ServiceState::Exited { how },
                });
            }
        }
        Ok(match self.manifest(&key, worktree)? {
            None => ServiceState::NotSet,
            Some(m) if !self.records.is_confirmed(project_of(&key), &m.command) => ServiceState::Unconfirmed { command: m.command },
            Some(_) => match space.and_then(|s| s.failed.lock().unwrap().clone()) {
                Some(why) => ServiceState::Failed { why },
                None => ServiceState::Stopped,
            },
        })
    }

    /// 启动产品服务，等到能打开。已经在运行就直接返回。等的时候要求停止就放弃。
    pub async fn start_service(&self, worktree: &Path) -> Result<Started> {
        self.launch(worktree, false).await
    }

    pub async fn restart_service(&self, worktree: &Path) -> Result<Started> {
        self.launch(worktree, true).await
    }

    async fn launch(&self, worktree: &Path, again: bool) -> Result<Started> {
        let key = key(worktree)?;
        let space = self.space(&key);
        // 先记下再去排队：排队时来的停止也算数
        let mut stops = space.stops.subscribe();
        let start = async {
            let mut live = space.live.lock().await;
            if again && let Some(mut service) = live.service.take() {
                service.stop().await;
            }
            self.start_in(&key, worktree, &space, &mut live).await
        };
        // 放弃时丢掉启动到一半的服务，它起的进程跟着结束
        tokio::select! {
            done = start => done,
            _ = stops.changed() => bail!("启动被停止了"),
        }
    }

    async fn start_in(&self, key: &str, worktree: &Path, space: &Space, live: &mut Live) -> Result<Started> {
        if live.gone {
            bail!("这个工作区已经结束了");
        }
        space.touch();
        if let Some(service) = live.service.as_ref().filter(|s| s.shown.exit().is_none()) {
            return Ok(Started { url: service.shown.url.clone(), moved: false });
        }
        live.service = None;
        let manifest = self.manifest(key, worktree)?.with_context(|| format!("项目里还没有 {FILE}，不知道怎么启动产品服务"))?;
        if !self.records.is_confirmed(project_of(key), &manifest.command) {
            bail!("启动命令还没有经过提出人确认（新写的，或确认后改过），不能运行：{}", manifest.command);
        }
        space.starting.store(true, Ordering::SeqCst);
        let _starting = Starting(&space.starting);
        let (port, moved) = self.records.assign(key)?;
        *space.failed.lock().unwrap() = None;
        let mut service = Service::spawn(worktree, &manifest, port)?;
        // 先给人看：启动时也能看日志
        *space.service.lock().unwrap() = Some(service.shown.clone());
        if let Err(e) = service.ready(port, Duration::from_secs(manifest.ready_seconds)).await {
            *space.failed.lock().unwrap() = Some(format!("{e:#}"));
            return Err(e);
        }
        let url = service.shown.url.clone();
        live.service = Some(service);
        space.touch();
        Ok(Started { url, moved })
    }

    pub async fn stop_service(&self, worktree: &Path) -> Result<()> {
        let space = self.spaces.lock().unwrap().get(&key(worktree)?).cloned();
        if let Some(space) = space {
            space.ask_to_stop();
            let mut live = space.live.lock().await;
            if let Some(mut service) = live.service.take() {
                service.stop().await;
            }
            *space.service.lock().unwrap() = None;
            *space.failed.lock().unwrap() = None;
        }
        Ok(())
    }

    /// 最近的日志；没有启动过是空的。
    pub fn service_log(&self, worktree: &Path, lines: usize) -> Result<String> {
        let space = self.spaces.lock().unwrap().get(&key(worktree)?).cloned();
        Ok(space.and_then(|s| s.service.lock().unwrap().as_ref().map(|s| s.log_tail(lines))).unwrap_or_default())
    }

    /// 用这个主人的标签页；浏览器没开就先开。工作区的 AI 只能打开自己的产品，所以产品服务要在运行；提出人的不用。
    pub async fn with_chrome<T>(&self, worktree: &Path, work: impl AsyncFnOnce(&Chrome) -> Result<T>) -> Result<T> {
        let key = key(worktree)?;
        let space = self.space(&key);
        let mut live = space.live.lock().await;
        if live.gone {
            bail!("这个工作区已经结束了");
        }
        let sites = if is_person(&key) {
            Vec::new()
        } else if let Some(sites) = self.records.sites(&key) {
            // 空的在浏览器里是“哪里都能去”，不能给 AI
            anyhow::ensure!(!sites.is_empty(), "集成测试清单里没有网页：先在“测试”里整理清单");
            sites
        } else {
            let service = live.service.as_ref().context("产品服务还没有启动，先启动它")?;
            match service.shown.exit() {
                None => vec![service.shown.url.clone()],
                Some(how) => bail!("产品服务{how}，先重新启动"),
            }
        };
        space.touch();
        if live.chrome.as_ref().is_some_and(|c| !c.is_open()) {
            live.chrome = None;
        }
        match &live.chrome {
            Some(chrome) if chrome.sites() != sites => {
                chrome.set_sites(&sites);
                self.clean_port(&key, chrome).await?;
            }
            Some(_) => {}
            None => {
                let project = project_of(&key);
                let chrome = Arc::new(self.shared_browser(&key).await?.open_for(owner_of(&key), &sites).await?);
                if !is_person(&key) {
                    let kept = self.keep(project).await;
                    self.clean_port(&key, &chrome).await?;
                    if let Ok(kept) = kept {
                        // 带不上就当没登录，不影响使用
                        let _ = chrome.bring(&kept, &self.products(project), &sites).await;
                    }
                }
                live.chrome = Some(chrome);
                *space.chrome.lock().unwrap() = live.chrome.clone();
            }
        }
        let done = work(live.chrome.as_ref().context("浏览器没有开起来")?).await;
        space.touch();
        done
    }

    /// 分到的端口以前的工作区用过：清掉那边留下的网页存储，否则会当成“已经有自己的登录”。没清成的下次再清。
    async fn clean_port(&self, key: &str, chrome: &Chrome) -> Result<()> {
        if !is_person(key) && self.records.has_stale_port(key) && chrome.forget_site(&chrome.home()).await.is_ok() {
            self.records.cleaned_port(key)?;
        }
        Ok(())
    }

    /// 这个项目的浏览器；没开就开，放回上次的登录和提出人开着的页面。
    async fn shared_browser(&self, key: &str) -> Result<Arc<Browser>> {
        let project = project_of(key);
        let shared = self.browsers.lock().unwrap().entry(project.into()).or_default().clone();
        let mut live = shared.0.lock().await;
        if let Some(browser) = live.as_ref().filter(|b| b.is_open()) {
            return Ok(browser.clone());
        }
        *live = None;
        let _one = self.opening.lock().await;
        self.make_room(project).await?;
        let program = self.root.join(CHROME);
        if !program.is_file() {
            bail!("还没有调试用的浏览器：把 Chrome for Testing 的 chrome-mac-arm64 文件夹放进 {}", self.root.join("tools/chrome-for-testing").display());
        }
        let profile = self.root.join(PROFILES).join(project).join(SHARED);
        let browser = Arc::new(Browser::start(&program, &profile).await?);
        let person = Arc::new(browser.open_for(PERSON, &[]).await?);
        // 放不回去就当没登录，不影响使用
        let _ = browser.put_back(&Kept::load(&profile), &self.products(project), &person).await;
        *live = Some(browser.clone());
        // 提出人的标签页一直在，他没来看也先登记上，关的时候才记得住。要用的就是他自己时，由外面登记
        if !is_person(key) {
            *self.space(&format!("{project}/{PERSON}")).chrome.lock().unwrap() = Some(person);
        }
        Ok(browser)
    }

    /// 这个项目的产品都在哪些地址上。
    fn products(&self, project: &str) -> Products {
        let mine: Vec<String> = self.records.keys().into_iter().filter(|k| project_of(k) == project).collect();
        let fixed: Vec<String> = mine.iter().filter_map(|k| self.records.sites(k)).flatten().collect();
        let own: Vec<String> = match self.records.confirmed(project) {
            Some(manifest) => mine.iter().filter_map(|k| self.records.port(k)).map(|port| manifest.url_on(port)).collect(),
            None => Vec::new(),
        };
        Products::new(&fixed, &own)
    }

    /// 这个项目现在用着的主人。
    fn members(&self, project: &str) -> Vec<(String, Arc<Space>)> {
        self.spaces.lock().unwrap().iter().filter(|(k, _)| project_of(k) == project).map(|(k, s)| (k.clone(), s.clone())).collect()
    }

    /// 存下登录和提出人开着的页面，返回最新的。浏览器没开着就是上次存的。
    async fn keep(&self, project: &str) -> Result<Kept> {
        let shared = self.browsers.lock().unwrap().get(project).cloned();
        let browser = match shared {
            Some(shared) => shared.0.lock().await.clone(),
            None => None,
        };
        let Some(browser) = browser.filter(|b| b.is_open()) else { return Ok(Kept::load(&self.root.join(PROFILES).join(project).join(SHARED))) };
        let (mut tabs, mut person) = (Vec::new(), None);
        for (key, space) in self.members(project) {
            if let Some(chrome) = space.chrome.lock().unwrap().clone().filter(|c| c.is_open()) {
                if is_person(&key) {
                    person = Some(chrome.clone());
                }
                tabs.push(chrome);
            }
        }
        browser.keep(&self.products(project), &tabs, person.as_deref()).await
    }

    /// 项目里最近一次有人用是多久以前；正在用是 None。
    fn project_idle_for(&self, project: &str) -> Option<Duration> {
        self.members(project).iter().map(|(_, s)| if s.live.try_lock().is_ok() { s.idle_for() } else { None }).try_fold(Duration::MAX, |least, idle| Some(least.min(idle?)))
    }

    /// 开着的满了就关掉闲置最久的；都在用就开不了。
    async fn make_room(&self, for_project: &str) -> Result<()> {
        let others: Vec<(String, Arc<Shared>)> = self.browsers.lock().unwrap().iter().filter(|(p, _)| *p != for_project).map(|(p, s)| (p.clone(), s.clone())).collect();
        let (mut open, mut idle) = (0, Vec::new());
        for (project, shared) in others {
            // 拿不到锁的正在开，算开着
            if shared.0.try_lock().is_ok_and(|b| b.as_ref().is_none_or(|b| !b.is_open())) {
                continue;
            }
            open += 1;
            idle.extend(self.project_idle_for(&project).map(|t| (t, project)));
        }
        if open < MAX_BROWSERS {
            return Ok(());
        }
        idle.sort();
        while let Some((_, project)) = idle.pop() {
            if self.close_idle_browser(&project, Duration::ZERO).await {
                return Ok(());
            }
        }
        bail!("已经开着 {MAX_BROWSERS} 个项目的浏览器，都在用，等其中一个结束再试")
    }

    /// 闲置够久才关。存登录要几秒，期间可能又有人用了，所以占住之后再看一次；关完才放开，这时来用的等着，再开一个新的。
    async fn close_idle_browser(&self, project: &str, limit: Duration) -> bool {
        // 没存成的，上次存的还在
        let _ = self.keep(project).await;
        let members = self.members(project);
        let mut held = Vec::new();
        for (_, space) in &members {
            // 占不住的正在用
            let Ok(live) = space.live.try_lock() else { return false };
            if space.idle_for().is_none_or(|t| t < limit) {
                return false;
            }
            held.push(live);
        }
        let shared = self.browsers.lock().unwrap().get(project).cloned();
        let Some(shared) = shared else { return false };
        // 不等：正在开的人可能在等我们手里的 `opening`
        let Ok(mut browser) = shared.0.try_lock() else { return false };
        for (_, space) in &members {
            space.chrome.lock().unwrap().take();
        }
        if let Some(browser) = browser.take() {
            browser.stop().await;
        }
        true
    }

    /// 不管有没有人用都关掉。关完才放开锁，免得用同一份数据又开一个。
    async fn close_browser(&self, project: &str) {
        let shared = self.browsers.lock().unwrap().get(project).cloned();
        let Some(shared) = shared else { return };
        let mut browser = shared.0.lock().await;
        for (_, space) in self.members(project) {
            space.chrome.lock().unwrap().take();
        }
        if let Some(browser) = browser.take() {
            browser.stop().await;
        }
    }

    /// 项目移除了：浏览器关掉，数据删掉。
    async fn drop_browser(&self, project: &str) -> Result<()> {
        self.close_browser(project).await;
        self.browsers.lock().unwrap().remove(project);
        self.spaces.lock().unwrap().retain(|k, _| project_of(k) != project);
        let dir = self.root.join(PROFILES).join(project);
        if !dir.exists() {
            return Ok(());
        }
        // 先改名：万一没删完，下次启动时认得出是不要的
        let gone = dir.with_file_name(format!("{GONE}{project}"));
        remove_dir(&gone)?;
        std::fs::rename(&dir, &gone).with_context(|| format!("无法删除浏览器数据 {}", dir.display()))?;
        remove_dir(&gone)
    }

    /// 关掉闲置的服务和浏览器，数据留着。应用定时调用。
    pub async fn sweep(&self) {
        self.sweep_idle(IDLE).await;
    }

    async fn sweep_idle(&self, limit: Duration) {
        let projects: Vec<String> = self.browsers.lock().unwrap().keys().cloned().collect();
        for project in &projects {
            // 先存再关标签页，关了就读不到 sessionStorage 了。应用被强行关掉时来不及存，所以没闲置也存
            let _ = self.keep(project).await;
        }
        let all: Vec<(String, Arc<Space>)> = self.spaces.lock().unwrap().iter().map(|(k, s)| (k.clone(), s.clone())).collect();
        for (key, space) in all {
            // 正在启动或操作的不算闲置；提出人的标签页跟着浏览器走
            let Ok(mut live) = space.live.try_lock() else { continue };
            if !is_person(&key) && space.idle_for().is_some_and(|t| t >= limit) {
                shut(&space, &mut live).await;
            }
        }
        for project in projects {
            if self.project_idle_for(&project).is_some_and(|t| t >= limit) {
                self.close_idle_browser(&project, limit).await;
            }
        }
        self.sweep_phones(limit).await;
    }

    fn space(&self, key: &str) -> Arc<Space> {
        self.spaces
            .lock()
            .unwrap()
            .entry(key.into())
            .or_insert_with(|| {
                Arc::new(Space {
                    live: Default::default(),
                    holds: AtomicUsize::new(0),
                    used: Mutex::new(Instant::now()),
                    starting: AtomicBool::new(false),
                    service: Default::default(),
                    failed: Default::default(),
                    chrome: Default::default(),
                    person: Default::default(),
                    watched: Default::default(),
                    phone: Default::default(),
                    stops: Default::default(),
                })
            })
            .clone()
    }

    async fn release(&self, key: &str) -> Result<()> {
        let space = self.spaces.lock().unwrap().remove(key);
        // 设备没删成也要接着清别的，最后再报
        let phone = self.release_phone(key, space.as_deref()).await;
        if let Some(space) = space {
            space.ask_to_stop();
            let mut live = space.live.lock().await;
            live.gone = true;
            shut(&space, &mut live).await;
        }
        self.records.forget(key)?;
        phone
    }

    /// 启动时整理浏览器数据。以前每个工作区一份：集成测试那份里有提出人登录过的，改作项目共用的，其余的不要了。
    /// 移除项目时没删完的接着删。
    fn settle_profiles(&self) -> Result<()> {
        let Ok(projects) = std::fs::read_dir(self.root.join(PROFILES)) else { return Ok(()) };
        for project in projects.flatten() {
            let (dir, name) = (project.path(), project.file_name().to_string_lossy().into_owned());
            if name.starts_with(GONE) {
                remove_dir(&dir)?;
                continue;
            }
            let shared = dir.join(SHARED);
            if !shared.exists() && dir.join("aitest").is_dir() {
                std::fs::rename(dir.join("aitest"), &shared)?;
            }
            for old in std::fs::read_dir(&dir)?.flatten().filter(|d| d.path() != shared) {
                remove_dir(&old.path())?;
            }
        }
        // 以前点“记住登录”存的：都在共用的浏览器里了
        remove_dir(&self.root.join("logins"))
    }
}

async fn shut(space: &Space, live: &mut Live) {
    space.chrome.lock().unwrap().take();
    space.service.lock().unwrap().take();
    // 先关标签页：反过来的话它会一直报连不上
    if let Some(chrome) = live.chrome.take() {
        chrome.close_all().await;
    }
    if let Some(mut service) = live.service.take() {
        service.stop().await;
    }
}

fn remove_dir(dir: &Path) -> Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e).with_context(|| format!("无法删除浏览器数据 {}", dir.display())),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests;
