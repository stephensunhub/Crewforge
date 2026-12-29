//! 每个工作区自己的调试环境：一个产品服务、一个浏览器，由 Crewforge 启动、分配端口、回收。
//! 见 docs/design-workspace-debug.md。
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

pub use chrome::{Chrome, Dialog, Event};
pub use config::{FILE, MOBILE_FILE, Manifest, Mobile};
pub use mcp::{Access, NAME as MCP_NAME, TOOL_PREFIX};
pub use phone::{PhoneOverview, PhoneState, Picture, Touch};
pub use person::{Go, Input, Overview, PageState};

use anyhow::{Context, Result, bail};
use config::Records;
use serde::Serialize;
use service::{Service, Shown};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// 同时开着的浏览器数，和默认的会话并发数一致
const MAX_BROWSERS: usize = 3;
/// 没人用多久后关掉
const IDLE: Duration = Duration::from_secs(600);
/// 多久没来取画面就算没人看了
const WATCHING: Duration = Duration::from_secs(10);
const CHROME: &str = "tools/chrome-for-testing/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing";
const PROFILES: &str = "browser";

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

/// 拿着它，这个工作区的服务和浏览器就不会因为闲置被关。
pub struct Hold(Arc<Space>);

impl Drop for Hold {
    fn drop(&mut self) {
        self.0.touch();
        self.0.holds.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct Host {
    root: PathBuf,
    records: Records,
    spaces: Mutex<HashMap<String, Arc<Space>>>,
    /// 数开着几个和再开一个要连着做
    opening: tokio::sync::Mutex<()>,
    entry: mcp::Entry,
    phones: phone::Phones,
}

/// 工作区的编号：`<项目>/<工作区>`。
fn key(worktree: &Path) -> Result<String> {
    let mut parts = worktree.components().rev().filter_map(|c| c.as_os_str().to_str());
    let (Some(name), Some(project)) = (parts.next(), parts.next()) else { bail!("无效的工作区路径 {}", worktree.display()) };
    Ok(format!("{project}/{name}"))
}

fn project_of(key: &str) -> &str {
    key.split('/').next().unwrap_or(key)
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
    let host = Arc::new(Host { root: root.into(), records: Records::open(root, ports)?, spaces: Default::default(), opening: Default::default(), entry: Default::default(), phones: phone::Phones::new(root, xcrun) });
    // 只是清理，没清掉不影响使用，下次再试
    let _ = host.drop_leftover_profiles();
    hosts.insert(root.into(), host.clone());
    Ok(host)
}

/// 工作区要删了或用不上了：停掉服务和浏览器，删掉浏览器数据和端口记录。没用过调试环境的什么都不做。
pub async fn release(root: &Path, worktree: &Path) -> Result<()> {
    host(root)?.release(&key(worktree)?).await
}

/// 项目从 Crewforge 移除：它所有工作区的都清掉，确认过的命令也忘掉。`worktrees` 是这个项目放工作区的目录。
pub async fn release_project(root: &Path, worktrees: &Path) -> Result<()> {
    let host = host(root)?;
    let project = worktrees.file_name().and_then(|n| n.to_str()).context("无效的工作区路径")?;
    let mut keys = host.records.keys();
    keys.extend(host.spaces.lock().unwrap().keys().cloned());
    for key in keys.iter().filter(|k| project_of(k) == project) {
        host.release(key).await?;
    }
    host.forget_project_login(project)?;
    host.records.forget_project(project)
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

    /// 集成测试的浏览器：测的是已经部署好的产品，能打开这几个地址，第一个当首页。登录状态一直留着，项目移除时才清。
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

    /// 用这个工作区的浏览器；没开就先开。产品服务要在运行：浏览器只能打开它的地址。
    pub async fn with_chrome<T>(&self, worktree: &Path, work: impl AsyncFnOnce(&Chrome) -> Result<T>) -> Result<T> {
        let key = key(worktree)?;
        let space = self.space(&key);
        let mut live = space.live.lock().await;
        if live.gone {
            bail!("这个工作区已经结束了");
        }
        let sites = match (self.records.sites(&key), &live.service) {
            (Some(sites), _) => sites,
            (None, Some(service)) => match service.shown.exit() {
                None => vec![service.shown.url.clone()],
                Some(how) => bail!("产品服务{how}，先重新启动"),
            },
            (None, None) => bail!("产品服务还没有启动，先启动它"),
        };
        space.touch();
        // 换过端口的要重开：浏览器只认启动时的地址
        if live.chrome.as_ref().is_some_and(|c| !c.is_open() || c.sites() != sites)
            && let Some(old) = live.chrome.take()
        {
            old.stop().await;
        }
        if live.chrome.is_none() {
            let _one = self.opening.lock().await;
            self.make_room(&key).await?;
            let program = self.root.join(CHROME);
            if !program.is_file() {
                bail!("还没有调试用的浏览器：把 Chrome for Testing 的 chrome-mac-arm64 文件夹放进 {}", self.root.join("tools/chrome-for-testing").display());
            }
            let profile = self.root.join(PROFILES).join(&key);
            let fresh = !profile.exists();
            let chrome = Arc::new(Chrome::start(&program, &profile, &sites).await?);
            if fresh {
                // 带不上就当没登录，不影响使用
                let _ = self.bring_login(&key, &chrome).await;
            }
            live.chrome = Some(chrome);
            *space.chrome.lock().unwrap() = live.chrome.clone();
        }
        let done = work(live.chrome.as_ref().context("浏览器没有开起来")?).await;
        space.touch();
        done
    }

    /// 开着的满了就关掉闲置最久的；都在用就开不了。
    async fn make_room(&self, for_key: &str) -> Result<()> {
        let others: Vec<Arc<Space>> = self.spaces.lock().unwrap().iter().filter(|(k, _)| *k != for_key).map(|(_, s)| s.clone()).collect();
        let (mut open, mut idle) = (0, Vec::new());
        for space in others {
            // 拿不到锁的正在用，算开着
            match space.live.try_lock() {
                Ok(live) if live.chrome.as_ref().is_none_or(|c| !c.is_open()) => continue,
                Ok(_) => idle.extend(space.idle_for().map(|t| (t, space.clone()))),
                Err(_) => {}
            }
            open += 1;
        }
        if open < MAX_BROWSERS {
            return Ok(());
        }
        idle.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
        for (_, space) in idle {
            if let Ok(mut live) = space.live.try_lock()
                && let Some(chrome) = live.chrome.take()
            {
                space.chrome.lock().unwrap().take();
                chrome.stop().await;
                return Ok(());
            }
        }
        bail!("已经开着 {MAX_BROWSERS} 个浏览器，都在用，等其中一个结束再试")
    }

    /// 关掉闲置的服务和浏览器，数据留着。应用定时调用。
    pub async fn sweep(&self) {
        self.sweep_idle(IDLE).await;
    }

    async fn sweep_idle(&self, limit: Duration) {
        let all: Vec<Arc<Space>> = self.spaces.lock().unwrap().values().cloned().collect();
        for space in all {
            // 正在启动或操作的不算闲置
            let Ok(mut live) = space.live.try_lock() else { continue };
            if space.idle_for().is_some_and(|t| t >= limit) {
                shut(&space, &mut live).await;
            } else if let Some(chrome) = live.chrome.as_ref().filter(|c| c.is_open()) {
                // 应用被强行关掉时来不及存，所以平时也存
                let _ = chrome.keep_session().await;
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
        // 先忘掉端口：万一目录没删掉，下次启动时按“没有端口记录”认出来再删
        self.records.forget(key)?;
        remove_dir(&self.root.join(PROFILES).join(key))?;
        phone
    }

    /// 没有端口记录的浏览器数据是上次没删完的。
    fn drop_leftover_profiles(&self) -> Result<()> {
        let known = self.records.keys();
        let Ok(projects) = std::fs::read_dir(self.root.join(PROFILES)) else { return Ok(()) };
        for project in projects.flatten() {
            for space in std::fs::read_dir(project.path())?.flatten() {
                if !known.contains(&key(&space.path())?) {
                    remove_dir(&space.path())?;
                }
            }
        }
        Ok(())
    }
}

async fn shut(space: &Space, live: &mut Live) {
    space.chrome.lock().unwrap().take();
    space.service.lock().unwrap().take();
    // 先关浏览器：反过来的话它会一直报连不上
    if let Some(chrome) = live.chrome.take() {
        chrome.stop().await;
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
