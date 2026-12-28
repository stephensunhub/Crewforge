//! 产品服务怎么启动（项目里的 `dev-service.json`），以及本机的记录：人确认过的命令、每个工作区的端口。

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const FILE: &str = "dev-service.json";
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

impl Manifest {
    /// 没有这份文件返回 None。
    pub fn load(worktree: &Path) -> Result<Option<Self>> {
        let text = match std::fs::read_to_string(worktree.join(FILE)) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("无法读取 {FILE}")),
        };
        let found: Self = serde_json::from_str(&text).with_context(|| format!("{FILE} 格式有误"))?;
        found.check()?;
        Ok(Some(found))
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

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Data {
    /// 项目 → 人确认过的启动方式
    confirmed: BTreeMap<String, Manifest>,
    /// 项目/工作区 → 端口。一直用同一个：浏览器按地址加端口存登录状态
    ports: BTreeMap<String, u16>,
}

pub(super) struct Records {
    path: PathBuf,
    ports: RangeInclusive<u16>,
    data: Mutex<Data>,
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
        let mut next = Data { confirmed: data.confirmed.clone(), ports: data.ports.clone() };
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
            d.ports.insert(key.into(), port);
            Ok((port, before.is_some()))
        })
    }

    pub fn forget(&self, key: &str) -> Result<()> {
        if self.port(key).is_none() {
            return Ok(());
        }
        self.change(|d| {
            d.ports.remove(key);
            Ok(())
        })
    }

    pub fn forget_project(&self, project: &str) -> Result<()> {
        if !self.data.lock().unwrap().confirmed.contains_key(project) && !self.keys().iter().any(|key| key.split('/').next() == Some(project)) {
            return Ok(());
        }
        self.change(|d| {
            d.confirmed.remove(project);
            d.ports.retain(|key, _| key.split('/').next() != Some(project));
            Ok(())
        })
    }

    pub fn keys(&self) -> Vec<String> {
        self.data.lock().unwrap().ports.keys().cloned().collect()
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
}
