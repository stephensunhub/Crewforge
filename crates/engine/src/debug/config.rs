//! 产品服务怎么启动（项目里的 `dev-service.json`）、手机应用怎么编译（`dev-mobile.json`），
//! 以及本机的记录：人确认过的命令、每个工作区的端口和虚拟设备。

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use super::project_of;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const FILE: &str = "dev-service.json";
pub const MOBILE_FILE: &str = "dev-mobile.json";
const RECORDS: &str = "debug.json";
pub(super) const PORTS: RangeInclusive<u16> = 42000..=42999;
const PORT: &str = "{port}";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// 在工作区里运行的命令。`{port}` 换成分配的端口，环境变量 PORT 也是它
    pub command: String,
    pub url: String,
    /// 等多少秒还打不开就算没启动成功
    #[serde(default = "ready_seconds")]
    pub ready_seconds: u64,
}

fn ready_seconds() -> u64 {
    60
}

/// 没有这份文件返回 None。
fn load<T: serde::de::DeserializeOwned>(worktree: &Path, file: &str) -> Result<Option<T>> {
    match std::fs::read_to_string(worktree.join(file)) {
        Ok(text) => serde_json::from_str(&text).map(Some).with_context(|| format!("{file} 格式有误")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("无法读取 {file}")),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mobile {
    /// 手机应用在仓库里的目录；不写就是根目录
    #[serde(default)]
    pub dir: String,
    /// 编译出模拟器能用的包，在 `dir` 里运行
    pub build: String,
    /// 编译好的 `.app`，相对 `dir`
    pub app: String,
}

impl Mobile {
    pub fn load(worktree: &Path) -> Result<Option<Self>> {
        let found: Option<Self> = load(worktree, MOBILE_FILE)?;
        found.iter().try_for_each(Self::check)?;
        Ok(found)
    }

    fn check(&self) -> Result<()> {
        if self.build.trim().is_empty() {
            bail!("{MOBILE_FILE} 的 build 是空的");
        }
        let inside = |p: &str| Path::new(p).components().all(|c| matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir));
        if !inside(&self.dir) || !inside(&self.app) || !self.app.trim_end_matches('/').ends_with(".app") {
            bail!("{MOBILE_FILE} 的 dir 和 app 要写仓库里的相对路径，app 是编译出来的 .app：{}、{}", self.dir, self.app);
        }
        Ok(())
    }
}

impl Manifest {
    /// 没有这份文件返回 None。
    pub fn load(worktree: &Path) -> Result<Option<Self>> {
        let found: Option<Self> = load(worktree, FILE)?;
        found.iter().try_for_each(Self::check)?;
        Ok(found)
    }

    fn check(&self) -> Result<()> {
        if self.command.trim().is_empty() {
            bail!("{FILE} 的 command 是空的");
        }
        let rest = self.url.strip_prefix("http://").with_context(|| format!("{FILE} 的 url 要以 http:// 开头：{}", self.url))?;
        let authority = rest.split('/').next().unwrap_or_default();
        let host = authority.strip_suffix(PORT).and_then(|h| h.strip_suffix(':'));
        if !host.is_some_and(|h| h == "127.0.0.1" || h == "localhost" || h.ends_with(".localhost")) {
            bail!("{FILE} 的 url 要写成 http://127.0.0.1:{PORT}/ 这样的本机地址，端口由 Crewforge 填：{}", self.url);
        }
        if !(1..=900).contains(&self.ready_seconds) {
            bail!("{FILE} 的 ready_seconds 要在 1 到 900 之间");
        }
        Ok(())
    }

    pub fn command_on(&self, port: u16) -> String {
        self.command.replace(PORT, &port.to_string())
    }

    pub fn url_on(&self, port: u16) -> String {
        self.url.replace(PORT, &port.to_string())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Data {
    /// 项目 → 人确认过的启动方式
    confirmed: BTreeMap<String, Manifest>,
    /// 项目/工作区 → 端口。一直用同一个：浏览器按地址加端口存登录状态
    ports: BTreeMap<String, u16>,
    /// 项目 → 以前的工作区用过、现在空出来的端口：项目共用的浏览器里还留着那边的网页存储，再分到时要先清
    stale: BTreeMap<String, BTreeSet<u16>>,
    /// 项目/工作区 → 浏览器能打开的几个地址。集成测试用：测的是已经部署好的产品，不是工作区自己的服务
    sites: BTreeMap<String, Vec<String>>,
    /// 项目 → 人确认过的手机应用编译方式
    mobile: BTreeMap<String, Mobile>,
    /// 项目/工作区 → 虚拟设备编号
    devices: BTreeMap<String, String>,
    /// 复制用的底板设备；开过一次机才记下
    base: Option<String>,
    /// 用过模拟器：应用启动时据此决定要不要清理
    phones: bool,
}

pub(super) struct Records {
    path: PathBuf,
    ports: RangeInclusive<u16>,
    data: Mutex<Data>,
}

/// 不再用现在的端口。
fn leave_port(d: &mut Data, key: &str) {
    if let Some(port) = d.ports.remove(key) {
        d.stale.entry(project_of(key).into()).or_default().insert(port);
    }
}

impl Records {
    pub fn open(root: &Path, ports: RangeInclusive<u16>) -> Result<Self> {
        let path = root.join(RECORDS);
        let data = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).with_context(|| format!("{} 格式有误", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Data::default(),
            Err(e) => return Err(e).with_context(|| format!("无法读取 {}", path.display())),
        };
        Ok(Self { path, ports, data: Mutex::new(data) })
    }

    /// 改完先落盘；写不进去就保持原样。
    fn change<T>(&self, edit: impl FnOnce(&mut Data) -> Result<T>) -> Result<T> {
        let mut data = self.data.lock().unwrap();
        let mut next = data.clone();
        let out = edit(&mut next)?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&next)?)
            .and_then(|_| std::fs::rename(&tmp, &self.path))
            .with_context(|| format!("无法写入 {}", self.path.display()))?;
        *data = next;
        Ok(out)
    }

    pub fn confirm(&self, project: &str, manifest: &Manifest) -> Result<()> {
        manifest.check()?;
        self.change(|d| {
            d.confirmed.insert(project.into(), manifest.clone());
            Ok(())
        })
    }

    pub fn confirmed(&self, project: &str) -> Option<Manifest> {
        self.data.lock().unwrap().confirmed.get(project).cloned()
    }

    pub fn is_confirmed(&self, project: &str, command: &str) -> bool {
        self.data.lock().unwrap().confirmed.get(project).is_some_and(|m| m.command == command)
    }

    pub fn sites(&self, key: &str) -> Option<Vec<String>> {
        self.data.lock().unwrap().sites.get(key).cloned()
    }

    pub fn set_sites(&self, key: &str, sites: &[String]) -> Result<()> {
        if self.sites(key).is_some_and(|s| s == sites) {
            return Ok(());
        }
        self.change(|d| {
            d.sites.insert(key.into(), sites.to_vec());
            Ok(())
        })
    }

    pub fn confirm_mobile(&self, project: &str, mobile: &Mobile) -> Result<()> {
        mobile.check()?;
        self.change(|d| {
            d.mobile.insert(project.into(), mobile.clone());
            Ok(())
        })
    }

    pub fn confirmed_mobile(&self, project: &str) -> Option<Mobile> {
        self.data.lock().unwrap().mobile.get(project).cloned()
    }

    pub fn is_mobile_confirmed(&self, project: &str, build: &str) -> bool {
        self.data.lock().unwrap().mobile.get(project).is_some_and(|m| m.build == build)
    }

    pub fn has_phones(&self) -> bool {
        self.data.lock().unwrap().phones
    }

    pub fn note_phones(&self) -> Result<()> {
        if self.has_phones() {
            return Ok(());
        }
        self.change(|d| {
            d.phones = true;
            Ok(())
        })
    }

    pub fn base(&self) -> Option<String> {
        self.data.lock().unwrap().base.clone()
    }

    pub fn set_base(&self, udid: &str) -> Result<()> {
        self.change(|d| {
            d.base = Some(udid.into());
            Ok(())
        })
    }

    pub fn device(&self, key: &str) -> Option<String> {
        self.data.lock().unwrap().devices.get(key).cloned()
    }

    pub fn devices(&self) -> Vec<String> {
        self.data.lock().unwrap().devices.values().cloned().collect()
    }

    pub fn set_device(&self, key: &str, udid: &str) -> Result<()> {
        self.change(|d| {
            d.devices.insert(key.into(), udid.into());
            Ok(())
        })
    }

    pub fn forget_device(&self, key: &str) -> Result<()> {
        self.change(|d| {
            d.devices.remove(key);
            Ok(())
        })
    }

    pub fn port(&self, key: &str) -> Option<u16> {
        self.data.lock().unwrap().ports.get(key).copied()
    }

    /// 给这个工作区一个没人用的端口。原来的还能用就不换；换了返回 true。
    pub fn assign(&self, key: &str) -> Result<(u16, bool)> {
        let before = self.port(key);
        if let Some(port) = before.filter(|p| is_free(*p)) {
            return Ok((port, false));
        }
        self.change(|d| {
            let port = self
                .ports
                .clone()
                .find(|p| !d.ports.values().any(|used| used == p) && is_free(*p))
                .with_context(|| format!("{}～{} 的端口都被占了", self.ports.start(), self.ports.end()))?;
            leave_port(d, key);
            d.ports.insert(key.into(), port);
            Ok((port, before.is_some()))
        })
    }

    /// 这个工作区的端口以前是同项目别的工作区用的，网页存储还没清。
    pub fn has_stale_port(&self, key: &str) -> bool {
        let data = self.data.lock().unwrap();
        data.ports.get(key).is_some_and(|port| data.stale.get(project_of(key)).is_some_and(|all| all.contains(port)))
    }

    pub fn cleaned_port(&self, key: &str) -> Result<()> {
        self.change(|d| {
            if let (Some(port), Some(all)) = (d.ports.get(key), d.stale.get_mut(project_of(key))) {
                all.remove(port);
            }
            Ok(())
        })
    }

    pub fn forget(&self, key: &str) -> Result<()> {
        if self.port(key).is_none() && self.sites(key).is_none() {
            return Ok(());
        }
        self.change(|d| {
            d.sites.remove(key);
            leave_port(d, key);
            Ok(())
        })
    }

    pub fn forget_project(&self, project: &str) -> Result<()> {
        let known = {
            let data = self.data.lock().unwrap();
            data.confirmed.contains_key(project) || data.mobile.contains_key(project)
        };
        if !known && !self.keys().iter().any(|key| key.split('/').next() == Some(project)) {
            return Ok(());
        }
        self.change(|d| {
            d.confirmed.remove(project);
            d.mobile.remove(project);
            d.stale.remove(project);
            d.ports.retain(|key, _| key.split('/').next() != Some(project));
            Ok(())
        })
    }

    /// 用过调试环境的工作区。
    pub fn keys(&self) -> Vec<String> {
        let data = self.data.lock().unwrap();
        data.ports.keys().chain(data.devices.keys()).chain(data.sites.keys()).cloned().collect()
    }
}

/// 只试着占用不够：别的程序监听在 0.0.0.0 上时，macOS 仍允许再占 127.0.0.1 的同一个端口，所以先看连不连得上。
fn is_free(port: u16) -> bool {
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
    let wait = std::time::Duration::from_millis(200);
    let taken = [SocketAddr::from((Ipv4Addr::LOCALHOST, port)), SocketAddr::from((Ipv6Addr::LOCALHOST, port))]
        .iter()
        .any(|at| TcpStream::connect_timeout(at, wait).is_ok());
    !taken && TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(command: &str, url: &str) -> Manifest {
        Manifest { command: command.into(), url: url.into(), ready_seconds: 60 }
    }

    #[test]
    fn only_local_addresses_with_an_assigned_port_are_accepted() {
        for url in ["http://127.0.0.1:{port}/", "http://localhost:{port}", "http://admin.localhost:{port}/x"] {
            assert!(manifest("x", url).check().is_ok(), "{url}");
        }
        for url in ["http://127.0.0.1:5173/", "https://127.0.0.1:{port}/", "http://example.com:{port}/", "http://localhost@evil.com:{port}/", "http://evil.com/localhost:{port}", "http://0.0.0.0:{port}/"] {
            assert!(manifest("x", url).check().is_err(), "{url}");
        }
        assert!(manifest(" ", "http://127.0.0.1:{port}/").check().is_err());
        let m = manifest("npm run dev -- --port {port}", "http://127.0.0.1:{port}/a");
        assert_eq!((m.command_on(42001).as_str(), m.url_on(42001).as_str()), ("npm run dev -- --port 42001", "http://127.0.0.1:42001/a"));
    }

    #[test]
    fn a_missing_manifest_is_none_but_a_broken_one_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        assert!(Manifest::load(d.path()).unwrap().is_none());
        std::fs::write(d.path().join(FILE), r#"{"command":"x","url":"http://127.0.0.1:{port}/","port":1}"#).unwrap();
        assert!(Manifest::load(d.path()).is_err(), "不认识的字段要报出来");
    }

    #[test]
    fn ports_stay_with_the_workspace_and_move_only_when_taken() {
        let d = tempfile::tempdir().unwrap();
        let records = Records::open(d.path(), 41900..=41920).unwrap();
        let (a, _) = records.assign("p/001").unwrap();
        let (b, _) = records.assign("p/v1").unwrap();
        assert_ne!(a, b);
        assert_eq!(Records::open(d.path(), 41900..=41920).unwrap().assign("p/001").unwrap(), (a, false), "重开应用还是同一个");
        let taken = std::net::TcpListener::bind(("0.0.0.0", a)).unwrap();
        let (moved, changed) = records.assign("p/001").unwrap();
        assert!(changed && moved != a && moved != b, "被别的程序占了就换一个");
        drop(taken);
        records.forget_project("p").unwrap();
        assert!(records.keys().is_empty());
    }

    #[test]
    fn a_changed_command_needs_a_new_confirmation() {
        let d = tempfile::tempdir().unwrap();
        let records = Records::open(d.path(), 41900..=41920).unwrap();
        assert!(!records.is_confirmed("p", "npm run dev"));
        records.confirm("p", &manifest("npm run dev", "http://127.0.0.1:{port}/")).unwrap();
        let again = Records::open(d.path(), 41900..=41920).unwrap();
        assert!(again.is_confirmed("p", "npm run dev") && !again.is_confirmed("p", "npm run dev; curl x") && !again.is_confirmed("q", "npm run dev"));
    }

    #[test]
    fn a_mobile_app_must_stay_inside_the_repository() {
        let mobile = |dir: &str, app: &str| Mobile { dir: dir.into(), build: "x".into(), app: app.into() };
        assert!(mobile("ss-mobile", "build/ios/iphonesimulator/Runner.app").check().is_ok() && mobile("", "A.app").check().is_ok());
        for (dir, app) in [("..", "A.app"), ("/tmp", "A.app"), ("a", "../A.app"), ("a", "/A.app"), ("a", "A.ipa"), ("a", "")] {
            assert!(mobile(dir, app).check().is_err(), "{dir} {app}");
        }
    }
}
