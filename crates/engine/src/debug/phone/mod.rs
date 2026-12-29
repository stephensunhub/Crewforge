//! 每个工作区自己的虚拟 iPhone：编译手机应用、装进去、打开、操作。见 docs/design-simulator-debug.md。
//! 归属、命令确认、闲置和回收都跟着工作区。提出人也有自己的一台，装项目主目录里的代码，不用选需求。
//! 不像浏览器那样共用一台：同一个应用在一台手机上只能装一个版本。

mod driver;
mod person;
mod screen;
mod simctl;

use super::config::Mobile;
use super::{Host, Starting, key, project_of};
use crate::command;
use anyhow::{Context, Result, bail};
pub use person::{PhoneOverview, Picture, Touch};
use driver::Driver;
use screen::{Hand, Screen};
use serde::Serialize;
use simctl::Simctl;
use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 同时开着几台：一台约占 3 GB 内存，还要留给编译
const MAX_PHONES: usize = 2;
const BUILD: Duration = Duration::from_secs(30 * 60);
const LOG_LINES: usize = 500;
const TAIL: usize = 40;

/// 手机应用现在怎么样。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PhoneState {
    /// 项目里没有 `dev-mobile.json`
    NotSet,
    /// 编译命令没有确认过，或确认后又变了
    Unconfirmed { command: String },
    Off,
    /// 正在编译、开机或安装
    Working { step: String },
    Running,
    Failed { why: String },
}

#[derive(Default)]
struct Live {
    driver: Option<Arc<Driver>>,
    /// 开着的设备
    udid: Option<String>,
    gone: bool,
}

/// 一个工作区的手机这一份。
#[derive(Default)]
pub(super) struct Phone {
    live: tokio::sync::Mutex<Live>,
    working: AtomicBool,
    /// 下面几项不用等 `live`
    step: Mutex<String>,
    failed: Mutex<Option<String>>,
    running: AtomicBool,
    log: Mutex<VecDeque<String>>,
    seen: Mutex<Screen>,
    driver: Mutex<Option<Arc<Driver>>>,
    /// 人最近一次操作
    person: Mutex<Option<Instant>>,
    /// 应用的编号和进程名
    app: Mutex<Option<(String, String)>>,
    stops: tokio::sync::watch::Sender<u64>,
}

impl Phone {
    fn say(&self, line: &str) {
        let mut log = self.log.lock().unwrap();
        log.push_back(line.trim_end().to_string());
        if log.len() > LOG_LINES {
            log.pop_front();
        }
    }

    fn at(&self, step: &str) {
        *self.step.lock().unwrap() = step.into();
        self.say(&format!("— {step}"));
    }

    fn tail(&self, lines: usize) -> String {
        let log = self.log.lock().unwrap();
        log.iter().skip(log.len().saturating_sub(lines)).cloned().collect::<Vec<_>>().join("\n")
    }
}

/// 所有工作区共用的：simctl、底板设备、开着哪些。
pub(super) struct Phones {
    ctl: Arc<Simctl>,
    /// 准备底板和代劳程序只做一次，开机时数数也在这里排队
    preparing: tokio::sync::Mutex<()>,
    /// 这次运行里开过机的，应用退出时关掉
    booted: Mutex<BTreeSet<String>>,
}

impl Phones {
    pub fn new(root: &Path, xcrun: PathBuf) -> Self {
        Self { ctl: Arc::new(Simctl::new(root, xcrun)), preparing: Default::default(), booted: Default::default() }
    }
}

impl Host {
    /// 提出人自己的那台装哪里的代码。`me` 是他的那一份，`dir` 是项目主目录。
    pub fn set_source(&self, me: &Path, dir: &Path) -> Result<()> {
        self.sources.lock().unwrap().insert(key(me)?, dir.into());
        Ok(())
    }

    fn source(&self, key: &str, worktree: &Path) -> PathBuf {
        self.sources.lock().unwrap().get(key).cloned().unwrap_or_else(|| worktree.into())
    }

    /// 能不能编译 `code` 里的手机应用；不能就说明差什么。开测前用，那时工作区可能还没建。
    pub fn check_mobile(&self, worktree: &Path, code: &Path) -> Result<()> {
        let mobile = Mobile::load(code)?.with_context(|| format!("项目里还没有编译命令（{}）：在工具栏的“iOS 模拟器”里点“让开发写”", super::config::MOBILE_FILE))?;
        if !self.records.is_mobile_confirmed(project_of(&key(worktree)?), &mobile.build) {
            bail!("编译命令还没有经过你确认：在工具栏的“iOS 模拟器”里看过再确认");
        }
        Ok(())
    }

    fn mobile(&self, key: &str, worktree: &Path) -> Result<Option<Mobile>> {
        Ok(Mobile::load(&self.source(key, worktree))?.or_else(|| self.records.confirmed_mobile(project_of(key))))
    }

    pub fn confirm_mobile(&self, worktree: &Path, mobile: &Mobile) -> Result<()> {
        self.records.confirm_mobile(project_of(&key(worktree)?), mobile)
    }

    /// 人在界面上看着这条命令点了确认。点的时候文件又变了就不算。
    pub fn confirm_mobile_shown(&self, worktree: &Path, command: &str) -> Result<()> {
        let mobile = Mobile::load(&self.source(&key(worktree)?, worktree))?.with_context(|| format!("工作区里没有 {} 了", super::config::MOBILE_FILE))?;
        if mobile.build != command {
            bail!("编译命令刚刚又变了，看过新的再确认：{}", mobile.build);
        }
        self.confirm_mobile(worktree, &mobile)
    }

    pub fn phone_state(&self, worktree: &Path) -> Result<PhoneState> {
        let key = key(worktree)?;
        let space = self.spaces.lock().unwrap().get(&key).cloned();
        if let Some(phone) = space.as_ref().map(|s| &s.phone) {
            if phone.working.load(Ordering::SeqCst) {
                return Ok(PhoneState::Working { step: phone.step.lock().unwrap().clone() });
            }
            if phone.running.load(Ordering::SeqCst) {
                return Ok(PhoneState::Running);
            }
        }
        Ok(match self.mobile(&key, worktree)? {
            None => PhoneState::NotSet,
            Some(m) if !self.records.is_mobile_confirmed(project_of(&key), &m.build) => PhoneState::Unconfirmed { command: m.build },
            Some(_) => match space.and_then(|s| s.phone.failed.lock().unwrap().clone()) {
                Some(why) => PhoneState::Failed { why },
                None => PhoneState::Off,
            },
        })
    }

    /// 编译、安装、打开。已经开着就换成新编译的。等的时候要求停止就放弃。
    pub async fn run_app(&self, worktree: &Path) -> Result<()> {
        let key = key(worktree)?;
        let space = self.space(&key);
        let phone = &space.phone;
        let mut stops = phone.stops.subscribe();
        let work = async {
            let mut live = phone.live.lock().await;
            if live.gone {
                bail!("这个工作区已经结束了");
            }
            let mobile = self.mobile(&key, worktree)?.with_context(|| format!("项目里还没有 {}，不知道怎么编译手机应用", super::config::MOBILE_FILE))?;
            if !self.records.is_mobile_confirmed(project_of(&key), &mobile.build) {
                bail!("编译命令还没有经过提出人确认（新写的，或确认后改过），不能运行：{}", mobile.build);
            }
            // 正在编译的不算闲置
            let _hold = self.hold(worktree)?;
            phone.working.store(true, Ordering::SeqCst);
            let _working = Starting(&phone.working);
            *phone.failed.lock().unwrap() = None;
            phone.log.lock().unwrap().clear();
            let done = self.put_on_phone(&key, worktree, &mobile, phone, &mut live).await;
            phone.running.store(done.is_ok(), Ordering::SeqCst);
            if let Err(e) = &done {
                *phone.failed.lock().unwrap() = Some(format!("{e:#}"));
            }
            done
        };
        tokio::select! {
            done = work => done,
            _ = stops.changed() => bail!("被停止了"),
        }
    }

    async fn put_on_phone(&self, key: &str, worktree: &Path, mobile: &Mobile, phone: &Phone, live: &mut Live) -> Result<()> {
        let dir = self.source(key, worktree).join(&mobile.dir);
        phone.at("编译");
        // 编译和开机互不相干，一起做
        let compile = async {
            let out = command::run_watched(&dir, &command::shell(&mobile.build), &[], BUILD, &|line| phone.say(line)).await?;
            match out.code {
                Some(0) => {
                    // 编译完了设备可能还没开好
                    phone.at("准备虚拟 iPhone");
                    Ok(())
                }
                Some(code) => bail!("编译没有通过（退出码 {code}）。输出末尾：\n{}", phone.tail(TAIL)),
                None => bail!("编译超过 {} 分钟，已经停掉", BUILD.as_secs() / 60),
            }
        };
        let ready = async {
            let (udid, run) = self.power_on(key, live.udid.as_deref()).await?;
            live.udid = Some(udid.clone());
            anyhow::Ok((udid, run))
        };
        let ((), (udid, run)) = tokio::try_join!(compile, ready)?;

        let app = dir.join(&mobile.app);
        if !app.join("Info.plist").is_file() {
            bail!("编译通过了，但没有找到 {}，核对 {} 里的 app", app.display(), super::config::MOBILE_FILE);
        }
        let info = |name: &'static str| {
            let plist = app.join("Info.plist");
            let argv: Vec<String> = ["/usr/bin/plutil", "-extract", name, "raw", "-o", "-", &plist.to_string_lossy()].map(String::from).into();
            async move { anyhow::Ok(command::run_args(Path::new("/"), &argv, &[], Duration::from_secs(20)).await?.text.trim().to_string()) }
        };
        let (id, process) = (info("CFBundleIdentifier").await?, info("CFBundleExecutable").await?);
        phone.at("安装");
        self.phones.ctl.install(&udid, &app).await?;
        phone.at("打开应用");
        let driver = match live.driver.take().filter(|d| d.is_alive()) {
            Some(driver) => driver,
            None => Arc::new(Driver::start(&self.phones.ctl, &run, &udid).await?),
        };
        live.driver = Some(driver.clone());
        *phone.driver.lock().unwrap() = Some(driver.clone());
        *phone.app.lock().unwrap() = Some((id.clone(), process));
        driver.ask(serde_json::json!({"do": "launch", "id": id})).await?;
        *phone.seen.lock().unwrap() = Screen::default();
        Ok(())
    }

    /// 准备好这个工作区的设备并开机，返回设备编号和代劳程序。
    async fn power_on(&self, key: &str, on: Option<&str>) -> Result<(String, PathBuf)> {
        let _one = self.phones.preparing.lock().await;
        let ctl = &self.phones.ctl;
        self.records.note_phones()?;
        let run = driver::build(ctl, &self.root).await?;
        if let Some(udid) = on {
            return Ok((udid.into(), run));
        }
        self.make_phone_room(key).await?;
        let devices = ctl.devices().await?;
        let exists = |udid: &String| devices.iter().any(|d| d.udid == *udid);
        let udid = match self.records.device(key).filter(exists) {
            Some(udid) => udid,
            None => {
                let base = match self.records.base().filter(exists) {
                    Some(base) => base,
                    None => {
                        // 中途取消也让它做完：不然会留下一台开着的设备。没来得及记下的，下次启动时清掉
                        let making = ctl.clone();
                        let base = tokio::spawn(async move { making.make_base().await }).await.context("准备模拟器中断了")??;
                        self.records.set_base(&base)?;
                        base
                    }
                };
                let udid = ctl.copy(&base, key).await?;
                self.records.set_device(key, &udid)?;
                udid
            }
        };
        self.phones.booted.lock().unwrap().insert(udid.clone());
        ctl.boot(&udid).await?;
        Ok((udid, run))
    }

    /// 开着的满了就关掉闲置最久的；都在用就开不了。
    async fn make_phone_room(&self, for_key: &str) -> Result<()> {
        let others: Vec<_> = self.spaces.lock().unwrap().iter().filter(|(k, _)| *k != for_key).map(|(k, s)| (k.clone(), s.clone())).collect();
        let (mut open, mut idle) = (0, Vec::new());
        for (key, space) in others {
            if self.booted(&key).is_none() {
                continue;
            }
            open += 1;
            // 拿不到锁的正在编译或操作
            if space.phone.live.try_lock().is_ok() {
                idle.extend(space.idle_for().map(|t| (t, key, space.clone())));
            }
        }
        if open < MAX_PHONES {
            return Ok(());
        }
        idle.sort_by_key(|(t, _, _)| std::cmp::Reverse(*t));
        for (_, key, space) in idle {
            if let Ok(mut live) = space.phone.live.try_lock() {
                return self.power_off(&key, &space.phone, &mut live).await;
            }
        }
        bail!("已经开着 {MAX_PHONES} 台模拟器，都在用，等其中一台空出来再试")
    }

    /// 这个工作区开着的设备。开机到一半被取消的也算。
    fn booted(&self, key: &str) -> Option<String> {
        self.records.device(key).filter(|udid| self.phones.booted.lock().unwrap().contains(udid))
    }

    async fn power_off(&self, key: &str, phone: &Phone, live: &mut Live) -> Result<()> {
        phone.running.store(false, Ordering::SeqCst);
        if let Some(driver) = live.driver.take() {
            driver.stop();
        }
        phone.driver.lock().unwrap().take();
        live.udid = None;
        if let Some(udid) = self.booted(key) {
            self.phones.ctl.shutdown(&udid).await?;
            self.phones.booted.lock().unwrap().remove(&udid);
        }
        Ok(())
    }

    /// 关机，应用数据留着。
    pub async fn stop_phone(&self, worktree: &Path) -> Result<()> {
        let key = key(worktree)?;
        let Some(space) = self.spaces.lock().unwrap().get(&key).cloned() else { return Ok(()) };
        space.phone.stops.send_modify(|n| *n += 1);
        let mut live = space.phone.live.lock().await;
        *space.phone.failed.lock().unwrap() = None;
        self.power_off(&key, &space.phone, &mut live).await
    }

    /// 编译输出，后面接应用最近的日志。
    pub async fn phone_log(&self, worktree: &Path, lines: usize) -> Result<String> {
        let Some(space) = self.spaces.lock().unwrap().get(&key(worktree)?).cloned() else { return Ok(String::new()) };
        let mut text = space.phone.tail(lines);
        let app = space.phone.app.lock().unwrap().clone();
        let udid = self.records.device(&key(worktree)?);
        if let (true, Some((_, process)), Some(udid)) = (space.phone.running.load(Ordering::SeqCst), app, udid) {
            let log = self.phones.ctl.log(&udid, &process).await?;
            let all: Vec<&str> = log.lines().collect();
            text.push_str(&format!("\n\n应用最近一分钟的日志：\n{}", all[all.len().saturating_sub(lines)..].join("\n")));
        }
        Ok(text)
    }

    /// 在手机上做一件事。代劳程序中途没了就重新启动，应用也重新打开。
    pub(super) async fn with_phone<T>(&self, worktree: &Path, work: impl AsyncFnOnce(Hand<'_>) -> Result<T>) -> Result<T> {
        let key = key(worktree)?;
        let space = self.space(&key);
        let phone = &space.phone;
        if phone.working.load(Ordering::SeqCst) {
            bail!("还在{}，过一会再试", phone.step.lock().unwrap());
        }
        let mut live = phone.live.lock().await;
        let app = phone.app.lock().unwrap().clone();
        let (Some(udid), Some((id, _)), true) = (live.udid.clone(), app, phone.running.load(Ordering::SeqCst)) else { bail!("应用没有在运行，先用 app_run") };
        space.touch();
        if live.driver.as_ref().is_none_or(|d| !d.is_alive()) {
            let run = driver::build(&self.phones.ctl, &self.root).await?;
            let driver = Arc::new(Driver::start(&self.phones.ctl, &run, &udid).await?);
            driver.ask(serde_json::json!({"do": "launch", "id": id})).await?;
            *phone.seen.lock().unwrap() = Screen::default();
            *phone.driver.lock().unwrap() = Some(driver.clone());
            live.driver = Some(driver);
        }
        let driver = live.driver.clone().context("模拟器没有准备好")?;
        let done = work(Hand { driver: &driver, seen: &phone.seen }).await;
        space.touch();
        done
    }

    /// 手机当前界面，一行一项。
    pub async fn read_phone(&self, worktree: &Path) -> Result<String> {
        self.with_phone(worktree, async |h| h.read().await).await
    }

    /// 闲置的关机。
    pub(super) async fn sweep_phones(&self, limit: Duration) {
        let all: Vec<_> = self.spaces.lock().unwrap().iter().map(|(k, s)| (k.clone(), s.clone())).collect();
        for (key, space) in all {
            let Ok(mut live) = space.phone.live.try_lock() else { continue };
            if space.idle_for().is_some_and(|t| t >= limit) {
                // 没关成的下一轮再关
                let _ = self.power_off(&key, &space.phone, &mut live).await;
            }
        }
    }

    /// 工作区结束：关机并删掉设备。`space` 是还在内存里的那份。
    pub(super) async fn release_phone(&self, key: &str, space: Option<&super::Space>) -> Result<()> {
        // 没关成也接着忘掉、删掉，最后再报
        let mut off = Ok(());
        if let Some(space) = space {
            space.phone.stops.send_modify(|n| *n += 1);
            let mut live = space.phone.live.lock().await;
            live.gone = true;
            off = self.power_off(key, &space.phone, &mut live).await;
        }
        if let Some(udid) = self.records.device(key) {
            // 先忘掉：没删成的下次启动时按“没有记录”认出来再删
            self.records.forget_device(key)?;
            self.phones.ctl.delete(&udid).await?;
        }
        off
    }

    /// 应用启动时调用：上次没关的关掉，没有记录的删掉。没用过模拟器的什么都不做。
    pub async fn tidy_phones(&self) -> Result<()> {
        if !self.records.has_phones() {
            return Ok(());
        }
        let _one = self.phones.preparing.lock().await;
        let known: Vec<String> = self.records.devices().into_iter().chain(self.records.base()).collect();
        for device in self.phones.ctl.devices().await? {
            if self.phones.booted.lock().unwrap().contains(&device.udid) {
                continue;
            }
            if !known.contains(&device.udid) {
                self.phones.ctl.delete(&device.udid).await?;
            } else if device.booted {
                self.phones.ctl.shutdown(&device.udid).await?;
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn phones_prefix(&self) -> &str {
        &self.phones.ctl.prefix
    }

    /// 应用退出时调用：设备不归我们的进程管，不会跟着退出。只发出关机，不等。
    pub fn shut_phones_on_exit(&self) {
        for udid in self.phones.booted.lock().unwrap().iter() {
            // 发不出去也没有别的办法，下次启动会再关
            let _ = std::process::Command::new(&self.phones.ctl.xcrun).args(["simctl", "shutdown", udid]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
        }
    }
}
