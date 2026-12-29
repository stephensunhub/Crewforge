//! 登录状态：关掉浏览器会丢的那部分先存下来、再开时放回去；按项目记住一份，新工作区的浏览器第一次打开就带上。
//! 只有 Cookie 和网页存储，没有密码。产品自己设的过期照样会过期。

use super::chrome::Chrome;
use super::{Host, key, project_of};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 放回网页存储时临时打开的空白页，由我们自己回应，不会请求产品
pub(super) const BLANK: &str = "/__crewforge_blank";
/// 各工作区端口不同，存的时候换成它
const PORT: &str = "{port}";
/// 浏览器数据目录里，关掉后会丢的那部分
const KEPT: &str = "crewforge-session.json";
const LOGINS: &str = "logins";
const QUICK: Duration = Duration::from_secs(3);

type Stored = BTreeMap<String, String>;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Login {
    cookies: Vec<Value>,
    /// 来源 → localStorage
    local: BTreeMap<String, Stored>,
    /// 来源 → sessionStorage
    session: BTreeMap<String, Stored>,
    /// 什么时候记的（Unix 毫秒）
    pub saved: u64,
}

impl Login {
    fn is_empty(&self) -> bool {
        self.cookies.is_empty() && self.local.is_empty() && self.session.is_empty()
    }

    fn load(path: &Path) -> Option<Self> {
        serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
    }

    /// 只有本人能读。
    fn save(&self, path: &Path) -> Result<()> {
        let tmp = path.with_extension("tmp");
        let write = || -> Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            // 上次没写完的可能还在，权限以新建的为准
            let _ = std::fs::remove_file(&tmp);
            std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?.write_all(serde_json::to_string(self)?.as_bytes())?;
            Ok(std::fs::rename(&tmp, path)?)
        };
        write().with_context(|| format!("无法保存登录状态 {}", path.display()))
    }

    /// 把来源里的端口换掉：存的时候换成占位，用的时候换成自己的。
    fn on_port(mut self, from: &str, to: &str) -> Self {
        let change = |all: BTreeMap<String, Stored>| all.into_iter().map(|(origin, kept)| (origin.strip_suffix(&format!(":{from}")).map(|host| format!("{host}:{to}")).unwrap_or(origin), kept)).collect();
        self.local = change(self.local);
        self.session = change(self.session);
        self
    }
}

/// 地址里的端口。
fn port_of(url: &str) -> &str {
    url.rsplit(':').next().unwrap_or_default().split('/').next().unwrap_or_default()
}

/// 地址里的主机名。
fn host_of(url: &str) -> &str {
    url.split("://").nth(1).unwrap_or(url).split(['/', ':']).next().unwrap_or_default()
}

impl Chrome {
    /// 现在的登录状态。`all` 是全部；否则只有关掉浏览器会丢的：没写有效期的 Cookie 和 sessionStorage。
    async fn capture(&self, all: bool) -> Result<Login> {
        let got = self.whole("Storage.getCookies", json!({})).await?;
        let ours = |c: &Value| {
            let domain = c["domain"].as_str().unwrap_or_default().trim_start_matches('.');
            self.origins().iter().map(|o| host_of(o)).any(|h| h == domain || h.ends_with(&format!(".{domain}")))
        };
        let cookies = got["cookies"].as_array().into_iter().flatten().filter(|c| ours(c) && (all || c["session"] == true)).map(|c| {
            let mut kept = json!({});
            for name in ["name", "value", "domain", "path", "secure", "httpOnly", "sameSite"] {
                if !c[name].is_null() {
                    kept[name] = c[name].clone();
                }
            }
            if c["session"] != true {
                kept["expires"] = c["expires"].clone();
            }
            kept
        });
        let mut login = Login { cookies: cookies.collect(), ..Login::default() };
        for page in self.each_tab("[location.origin, {...localStorage}, {...sessionStorage}]", QUICK).await {
            let Some(origin) = page[0].as_str().filter(|o| self.origins().iter().any(|a| a == o)) else { continue };
            let stored = |v: &Value| serde_json::from_value::<Stored>(v.clone()).unwrap_or_default();
            for (into, found) in [(&mut login.local, stored(&page[1])), (&mut login.session, stored(&page[2]))] {
                if !found.is_empty() {
                    into.entry(origin.into()).or_default().extend(found);
                }
            }
        }
        if !all {
            login.local.clear();
        }
        login.saved = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        Ok(login)
    }

    /// 放回当前标签页。放完停在空白页，由调用方打开页面。
    async fn restore(&self, login: &Login) -> Result<()> {
        if !login.cookies.is_empty() {
            self.whole("Storage.setCookies", json!({"cookies": login.cookies})).await?;
        }
        let nothing = Stored::new();
        let origins: std::collections::BTreeSet<&String> = login.local.keys().chain(login.session.keys()).collect();
        for origin in origins.into_iter().filter(|o| self.origins().contains(o)) {
            self.open(&format!("{origin}{BLANK}")).await?;
            let (local, session) = (login.local.get(origin).unwrap_or(&nothing), login.session.get(origin).unwrap_or(&nothing));
            self.eval(&format!("(() => {{ for (const [k, v] of Object.entries({})) localStorage.setItem(k, v); for (const [k, v] of Object.entries({})) sessionStorage.setItem(k, v); }})()", json!(local), json!(session))).await?;
        }
        // 后退时不要回到这些空白页
        self.send("Page.resetNavigationHistory", json!({})).await?;
        Ok(())
    }

    /// 存下关掉就会丢的登录状态。
    pub(super) async fn keep_session(&self) -> Result<()> {
        // 弹着框时页面不回应；上次存的还在
        if self.dialog().is_some() {
            return Ok(());
        }
        let login = self.capture(false).await?;
        login.save(&self.profile().join(KEPT))
    }

    /// 刚打开时放回去。
    pub(super) async fn put_back_session(&self) -> Result<()> {
        match Login::load(&self.profile().join(KEPT)) {
            Some(login) if !login.is_empty() => self.restore(&login).await,
            _ => Ok(()),
        }
    }
}

impl Host {
    fn login_file(&self, project: &str) -> PathBuf {
        self.root.join(LOGINS).join(format!("{project}.json"))
    }

    /// 这个项目记住的登录是什么时候的（Unix 毫秒）；没记过是 None。
    pub(super) fn login_saved(&self, key: &str) -> Option<u64> {
        Login::load(&self.login_file(project_of(key))).map(|l| l.saved)
    }

    /// 记住这个工作区浏览器现在的登录状态，同一个项目的新工作区都带上。
    pub async fn remember_login(&self, worktree: &Path) -> Result<()> {
        let chrome = self.browser(worktree)?.1;
        chrome.ensure_no_dialog()?;
        let login = chrome.capture(true).await?;
        if login.is_empty() {
            bail!("页面里没有登录状态可记，先在这里登录");
        }
        login.on_port(port_of(chrome.home()), PORT).save(&self.login_file(project_of(&key(worktree)?)))
    }

    /// 把项目记住的登录放进这个工作区的浏览器，回到首页。
    pub async fn use_login(&self, worktree: &Path) -> Result<()> {
        let chrome = self.browser(worktree)?.1;
        chrome.ensure_no_dialog()?;
        self.bring_login(&key(worktree)?, &chrome).await?;
        chrome.open(chrome.home()).await
    }

    pub(super) async fn bring_login(&self, key: &str, chrome: &Chrome) -> Result<()> {
        match Login::load(&self.login_file(project_of(key))) {
            Some(login) => chrome.restore(&login.on_port(PORT, port_of(chrome.home()))).await,
            None => Ok(()),
        }
    }

    pub fn forget_login(&self, worktree: &Path) -> Result<()> {
        self.forget_project_login(project_of(&key(worktree)?))
    }

    pub(super) fn forget_project_login(&self, project: &str) -> Result<()> {
        match std::fs::remove_file(self.login_file(project)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e).context("无法删掉记住的登录"),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_moves_to_another_port_but_other_sites_stay() {
        let kept = |v: &str| Stored::from([("token".into(), v.into())]);
        let login = Login { local: [("http://127.0.0.1:42000".into(), kept("a")), ("http://localhost:8088".into(), kept("b"))].into(), ..Login::default() };
        let saved = login.clone().on_port("42000", PORT);
        assert!(saved.local.contains_key("http://127.0.0.1:{port}") && saved.local.contains_key("http://localhost:8088"));
        assert!(saved.on_port(PORT, "42007").local.contains_key("http://127.0.0.1:42007"));
        assert_eq!((port_of("http://127.0.0.1:42000/a"), host_of("http://admin.localhost:8088/x")), ("42000", "admin.localhost"));
    }

    #[test]
    fn only_the_owner_can_read_a_saved_login() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("a/b.json");
        let login = Login { cookies: vec![json!({"name": "x"})], ..Login::default() };
        login.save(&path).unwrap();
        login.save(&path).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(Login::load(&path), Some(login));
    }
}
