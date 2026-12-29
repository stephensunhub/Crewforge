//! 登录状态。同一个项目的标签页共用一个浏览器，写了有效期的 Cookie 和网页存储 Chrome 自己会留着、大家看得到；
//! 这里补上它不管的两样：
//! - 关掉浏览器会丢的（没写有效期的 Cookie、sessionStorage、提出人开着哪些页面）：平时每分钟存、关之前存，再开时放回去。
//! - 网页存储按“地址加端口”分开，而各工作区的产品端口不同：AI 第一次打开自己那份产品时，把别的端口上的登录带过去。
//!
//! 只存这个项目的产品地址下的，提出人去别的网站登录的不碰，无痕标签页里的也不碰。没有密码。产品自己设的过期照样会过期。

use super::chrome::{Browser, Chrome, origin_of};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// 放回网页存储时临时打开的空白页，由我们自己回应，不会请求产品
pub(super) const BLANK: &str = "/__crewforge_blank";
/// 各工作区端口不同，存的时候换成它
const PORT: &str = "{port}";
/// 浏览器数据目录里，Chrome 自己不管的那部分
const KEPT: &str = "crewforge-session.json";
const QUICK: Duration = Duration::from_secs(3);

type Stored = BTreeMap<String, String>;

/// 这个项目的产品在哪些地址上。
#[derive(Debug, Clone, Default)]
pub(super) struct Products {
    /// 固定的地址：测试清单里写的
    pub fixed: BTreeSet<String>,
    /// 各工作区自己启动的：主机名一样，只有端口不同
    pub own: BTreeSet<String>,
}

impl Products {
    pub fn new(fixed: &[String], own: &[String]) -> Self {
        let origins = |all: &[String]| all.iter().map(|s| origin_of(s).to_string()).collect();
        Self { fixed: origins(fixed), own: origins(own) }
    }

    /// 存的时候用的名字：各工作区的算同一个地方。不是这个项目的产品返回 None。
    fn name(&self, origin: &str) -> Option<String> {
        if self.own.contains(origin) {
            return origin.rsplit_once(':').map(|(host, _)| format!("{host}:{PORT}"));
        }
        self.fixed.contains(origin).then(|| origin.to_string())
    }

    fn has_host(&self, domain: &str) -> bool {
        self.fixed.iter().chain(&self.own).map(|o| host_of(o)).any(|h| h == domain || h.ends_with(&format!(".{domain}")))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Kept {
    cookies: Vec<Value>,
    /// 地址 → localStorage
    local: BTreeMap<String, Stored>,
    /// 地址 → sessionStorage
    session: BTreeMap<String, Stored>,
    /// 提出人开着的页面，最后一个是当前的
    pages: Vec<String>,
}

impl Kept {
    pub fn load(profile: &Path) -> Self {
        // 读不出来就当没有，不影响使用
        std::fs::read_to_string(profile.join(KEPT)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    /// 只有本人能读。
    fn save(&self, profile: &Path) -> Result<()> {
        let path = profile.join(KEPT);
        let tmp = path.with_extension("tmp");
        let write = || -> Result<()> {
            // 上次没写完的可能还在，权限以新建的为准
            let _ = std::fs::remove_file(&tmp);
            std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?.write_all(serde_json::to_string(self)?.as_bytes())?;
            Ok(std::fs::rename(&tmp, &path)?)
        };
        write().with_context(|| format!("无法保存登录状态 {}", path.display()))
    }
}

/// 地址里的主机名。
fn host_of(url: &str) -> &str {
    url.split("://").nth(1).unwrap_or(url).split(['/', ':']).next().unwrap_or_default()
}

impl Browser {
    /// 把现在的样子记下来并存好。`tabs` 是各主人的标签页，提出人的写在 `person`。
    pub async fn keep(&self, products: &Products, tabs: &[Arc<Chrome>], person: Option<&Chrome>) -> Result<Kept> {
        let mut kept = Kept::load(self.profile());
        let got = self.whole("Storage.getCookies", json!({})).await?;
        let ours = |c: &&Value| c["session"] == true && products.has_host(c["domain"].as_str().unwrap_or_default().trim_start_matches('.'));
        kept.cookies = got["cookies"].as_array().into_iter().flatten().filter(ours).map(|c| {
            let names = ["name", "value", "domain", "path", "secure", "httpOnly", "sameSite"];
            Value::Object(names.iter().filter(|n| !c[**n].is_null()).map(|n| (n.to_string(), c[*n].clone())).collect())
        }).collect();
        // 地址 → 几个标签页看到的。都空了说明退出登录了，存的也要去掉，不然以后又带出来
        let mut seen: BTreeMap<String, (Stored, Stored)> = BTreeMap::new();
        for chrome in tabs {
            for page in chrome.each_tab("[location.origin, {...localStorage}, {...sessionStorage}]", QUICK).await {
                let Some(name) = page[0].as_str().and_then(|o| products.name(o)) else { continue };
                let stored = |v: &Value| serde_json::from_value::<Stored>(v.clone()).unwrap_or_default();
                let (local, session) = seen.entry(name).or_default();
                local.extend(stored(&page[1]));
                session.extend(stored(&page[2]));
            }
        }
        for (name, (local, session)) in seen {
            for (all, found) in [(&mut kept.local, local), (&mut kept.session, session)] {
                if found.is_empty() { all.remove(&name) } else { all.insert(name.clone(), found) };
            }
        }
        if let Some(person) = person {
            kept.pages = person.tabs().await.into_iter().filter(|t| t.private.is_none()).map(|t| t.url).filter(|u| u.starts_with("http")).collect();
        }
        kept.save(self.profile())?;
        Ok(kept)
    }

    /// 刚开起来时放回去：登录，和提出人上次开着的页面。
    pub async fn put_back(&self, kept: &Kept, products: &Products, person: &Chrome) -> Result<()> {
        if !kept.cookies.is_empty() {
            self.whole("Storage.setCookies", json!({"cookies": kept.cookies})).await?;
        }
        for (i, url) in kept.pages.iter().enumerate() {
            if i > 0 {
                person.new_tab().await?;
            }
            // 产品可能还没启动，打不开就停在那里，和普通浏览器一样
            let _ = person.bring(kept, products, &[url.clone()]).await;
            let _ = tokio::time::timeout(QUICK, person.open(url)).await;
        }
        Ok(())
    }
}

impl Chrome {
    /// 清掉这个地址的网页存储（localStorage、IndexedDB、Service Worker 等）。Cookie 不分端口、是大家共用的，不动。
    pub(super) async fn forget_site(&self, url: &str) -> Result<()> {
        self.send("Storage.clearDataForOrigin", json!({"origin": origin_of(url), "storageTypes": "local_storage,indexeddb,websql,service_workers,cache_storage,file_systems"})).await.map(|_| ())
    }

    /// 给当前标签页带上这几个地址的登录。那边已经有自己的网页存储就不动。放完停在空白页，由调用方打开页面。
    pub(super) async fn bring(&self, kept: &Kept, products: &Products, urls: &[String]) -> Result<()> {
        let nothing = Stored::new();
        let mut went = false;
        for origin in urls.iter().map(|u| origin_of(u)).collect::<BTreeSet<_>>() {
            let Some(name) = products.name(origin) else { continue };
            let (local, session) = (kept.local.get(&name).unwrap_or(&nothing), kept.session.get(&name).unwrap_or(&nothing));
            if local.is_empty() && session.is_empty() {
                continue;
            }
            self.open(&format!("{origin}{BLANK}")).await?;
            self.eval(&format!("(() => {{ if (localStorage.length === 0) for (const [k, v] of Object.entries({})) localStorage.setItem(k, v); for (const [k, v] of Object.entries({})) sessionStorage.setItem(k, v); }})()", json!(local), json!(session))).await?;
            went = true;
        }
        if went {
            // 后退时不要回到这些空白页
            self.send("Page.resetNavigationHistory", json!({})).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspaces_share_one_name_and_other_sites_are_left_alone() {
        let p = Products::new(&["http://localhost:8088/x".into()], &["http://127.0.0.1:42000/".into(), "http://127.0.0.1:42001/".into()]);
        assert_eq!(p.name("http://127.0.0.1:42001").as_deref(), Some("http://127.0.0.1:{port}"));
        assert_eq!(p.name("http://localhost:8088").as_deref(), Some("http://localhost:8088"));
        assert_eq!((p.name("https://example.com"), p.name("http://127.0.0.1:9")), (None, None));
        assert!(p.has_host("localhost") && !p.has_host("example.com"));
        assert_eq!(host_of("http://admin.localhost:8088/x"), "admin.localhost");
    }
}
