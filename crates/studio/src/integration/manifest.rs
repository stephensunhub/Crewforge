//! 集成测试清单 `integration-tests.json`：产品有哪些端、要什么环境、用什么账号，每个业务功能在哪个端测。
//! 见 docs/design-integration-test.md 第 5 节。

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

/// 本机环境的清单
pub const FILE: &str = "integration-tests.json";

/// 环境的清单文件；`env` 是空指本机，别的环境按名字各一份 `integration-tests.<名字>.json`。
pub fn file(env: &str) -> String {
    if env.is_empty() { FILE.into() } else { format!("integration-tests.{env}.json") }
}

/// 环境名会拼进文件名。
pub fn check_name(env: &str) -> Result<()> {
    if env.trim() != env || env.is_empty() || env == "本机" || env.chars().count() > 20 || env.contains(['/', '\\', '.', ':']) || env.chars().any(char::is_control) {
        bail!("环境名要在 20 字以内，不能是“本机”，不能带 / \\ . :");
    }
    Ok(())
}

/// 项目里除本机以外登记了哪些环境。
pub fn targets(root: &Path) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok()?.file_name().to_str()?.strip_prefix("integration-tests.")?.strip_suffix(".json").map(str::to_string))
        .filter(|n| check_name(n).is_ok())
        .collect();
    found.sort();
    found
}
/// 端的种类和给人看的叫法
pub const KINDS: &[(&str, &str)] = &[("web", "网页"), ("api", "后端接口"), ("cli", "命令行"), ("mobile", "手机应用"), ("desktop", "桌面应用")];
/// 现在 AI 能测的
pub const SUPPORTED: &[&str] = &["web", "api", "mobile"];
/// 测试说明每批都要带上，太长了又贵又看不过来
const GUIDES_LIMIT: usize = 40_000;
const HOWS: &[&str] = &["register", "login", "secret"];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub environments: Vec<Environment>,
    pub surfaces: Vec<Surface>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<Account>,
    /// 业务功能（docs/用例/ 下的文件名）→ 默认在哪些端测；个别用例不同的，再用用例编号写一项
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cases: BTreeMap<String, Vec<String>>,
    /// 先测哪些业务功能；没写到的排在后面
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<String>,
    /// 项目自己写的测试说明（怎么操作、踩过哪些坑），文件路径；原文放进提示，不靠摘要
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guides: Vec<String>,
    /// 项目自己的规矩，原样放进提示
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<String>,
    /// 这份清单的地址不在本机。本机那份不能写
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remote: bool,
    /// 这个环境不测的：业务功能名或用例编号 → 原因
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub skip: BTreeMap<String, String>,
    /// 整理时查不到、要提出人回答的问题；有没答的就不能启用
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
}

/// 产品要跑成什么样。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Environment {
    pub name: String,
    /// 全部通过才算准备好
    pub ready: Vec<Ready>,
    /// 输出正在运行的是哪个版本的命令
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    /// 按顺序启动产品的命令；只给人看，系统和 AI 都不自动运行
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub start: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub start_note: String,
}

/// 一项检查：网址打得开，或命令正常结束。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ready {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub http: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
}

/// 用户接触产品的地方。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Surface {
    pub name: String,
    pub kind: String,
    pub environment: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<String>,
    /// 说明在哪份文档里
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub guide: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub name: String,
    /// register：AI 自己注册；login：人先在 Crewforge 的浏览器里登录好；secret：密钥（还不支持）
    pub how: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

impl Manifest {
    /// 测网页时浏览器能打开的地址，第一个当首页。本机的另加 127.0.0.1 那个写法：
    /// 登录状态按网址分开，两个账户要同时在线时各用一个。
    pub fn sites(&self) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        for url in self.surfaces.iter().filter(|s| s.kind == "web").map(|s| s.url.trim().to_string()) {
            let twin = url.replacen("://localhost", "://127.0.0.1", 1);
            for one in [url, twin] {
                if !one.is_empty() && !found.contains(&one) {
                    found.push(one);
                }
            }
        }
        found
    }

    /// 清单里不在本机的域名；要提出人在这台电脑上确认过才会访问。
    pub fn hosts(&self) -> Vec<String> {
        let urls = self.surfaces.iter().map(|s| &s.url).chain(self.environments.iter().flat_map(|e| &e.ready).map(|r| &r.http));
        let found: BTreeSet<String> = urls.filter(|u| !u.is_empty() && !is_local(u)).filter_map(|u| host(u).map(str::to_string)).collect();
        found.into_iter().collect()
    }

    pub fn surface(&self, name: &str) -> Option<&Surface> {
        self.surfaces.iter().find(|s| s.name == name)
    }

    /// 这条用例在哪些端测：用例里写的优先，再看清单里这条用例的、业务功能的，只有一个端时不用写。
    pub fn places(&self, feature: &str, id: &str, own: &[String]) -> Vec<String> {
        if !own.is_empty() {
            return own.to_vec();
        }
        match (self.cases.get(id).or_else(|| self.cases.get(feature)), self.surfaces.as_slice()) {
            (Some(names), _) => names.clone(),
            (None, [only]) => vec![only.name.clone()],
            _ => Vec::new(),
        }
    }
}

/// 项目里某个环境的清单；还没有是 None。
pub fn load(root: &Path, env: &str) -> Result<Option<Manifest>> {
    let name = file(env);
    match std::fs::read_to_string(root.join(&name)) {
        Ok(text) => Ok(Some(serde_json::from_str(&text).with_context(|| format!("{name} 格式有误"))?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("无法读取 {name}")),
    }
}

/// `guides` 的原文，每份前面写明是哪个文件。
pub fn guides(m: &Manifest, root: &Path) -> Result<String> {
    let mut all = String::new();
    for path in &m.guides {
        if Path::new(path).components().any(|c| !matches!(c, Component::Normal(_))) {
            bail!("测试说明 {path} 要写仓库里的相对路径");
        }
        let text = std::fs::read_to_string(root.join(path)).with_context(|| format!("{FILE} 的 guides 写的 {path} 读不出来"))?;
        all.push_str(&format!("=== {path} ===\n{}\n\n", text.trim()));
    }
    if all.chars().count() > GUIDES_LIMIT {
        bail!("guides 的说明一共 {} 字，超过 {GUIDES_LIMIT} 字：只留讲怎么操作、怎么判断的", all.chars().count());
    }
    Ok(all)
}

/// 网址里的主机名；不是 http(s) 是 None。
fn host(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("http://").or_else(|| url.strip_prefix("https://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.contains('@') {
        return None;
    }
    if let Some(v6) = authority.strip_prefix('[') {
        return v6.split(']').next();
    }
    authority.split(':').next().filter(|h| !h.is_empty())
}

/// 本机地址。本机环境的清单只能写这些；别的环境要写 `remote`，由提出人确认域名。
pub fn is_local(url: &str) -> bool {
    host(url).is_some_and(|h| matches!(h, "localhost" | "127.0.0.1" | "::1") || h.ends_with(".localhost") || h.ends_with(".test"))
}

/// docs/用例/ 下有哪些业务功能。
pub fn features(root: &Path) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(root.join("docs/用例"))
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok()?.file_name().to_str()?.strip_suffix(".md").filter(|n| !n.starts_with('.')).map(str::to_string))
        .collect();
    found.sort();
    found
}

/// 不运行就看得出来的问题。
pub fn problems(m: &Manifest, root: &Path) -> Vec<String> {
    // 还有要问提出人的：先拿去问，答完再查
    if !m.missing.is_empty() {
        return Vec::new();
    }
    // 远程的网页地址要加密：账号会在上面输
    let reachable = |url: &str| is_local(url) || (m.remote && url.starts_with("https://") && host(url).is_some());
    let wanted = if m.remote { "本机或 https" } else { "本机" };
    let mut found = Vec::new();
    let mut names = |what: &str, list: Vec<&String>| {
        let mut seen = BTreeSet::new();
        for n in list {
            if n.trim().is_empty() || !seen.insert(n) {
                found.push(format!("{what}的 name 要写，而且不能重复：{n:?}"));
            }
        }
    };
    names("environments", m.environments.iter().map(|e| &e.name).collect());
    names("surfaces", m.surfaces.iter().map(|s| &s.name).collect());
    names("accounts", m.accounts.iter().map(|a| &a.name).collect());
    if m.surfaces.is_empty() {
        found.push("surfaces 是空的，没有写产品有哪些端".into());
    }
    for e in &m.environments {
        if e.ready.is_empty() {
            found.push(format!("环境 {}：ready 要写至少一项检查，不然不知道产品起没起来", e.name));
        }
        for r in &e.ready {
            if r.name.trim().is_empty() || r.http.is_empty() == r.command.trim().is_empty() {
                found.push(format!("环境 {} 的检查 {:?}：要写 name，http 和 command 写且只写一个", e.name, r.name));
            } else if !r.http.is_empty() && !reachable(&r.http) {
                found.push(format!("环境 {} 的检查 {}：{} 不是{wanted}地址", e.name, r.name, r.http));
            } else if m.remote && !r.command.is_empty() {
                found.push(format!("环境 {} 的检查 {}：远程环境只能用 http 检查，系统不在远程环境上跑命令", e.name, r.name));
            }
        }
        if m.remote && !e.version.is_empty() {
            found.push(format!("环境 {}：远程环境不写 version", e.name));
        }
    }
    for s in &m.surfaces {
        if !KINDS.iter().any(|(k, _)| *k == s.kind) {
            found.push(format!("端 {}：kind 只能写 {}", s.name, KINDS.iter().map(|k| k.0).collect::<Vec<_>>().join("、")));
        }
        if !m.environments.iter().any(|e| e.name == s.environment) {
            found.push(format!("端 {}：environment 写的 {:?} 不在 environments 里", s.name, s.environment));
        }
        if m.remote && s.kind != "web" {
            found.push(format!("端 {}：远程环境现在只支持网页", s.name));
        }
        if ["web", "api"].contains(&s.kind.as_str()) && !reachable(&s.url) {
            found.push(format!("端 {}：url 要写{wanted}地址，现在是 {:?}", s.name, s.url));
        }
        for a in s.accounts.iter().filter(|a| !m.accounts.iter().any(|x| x.name == **a)) {
            found.push(format!("端 {}：账号 {a} 不在 accounts 里", s.name));
        }
        if !s.guide.is_empty() && !root.join(&s.guide).is_file() {
            found.push(format!("端 {}：guide 写的 {} 不存在", s.name, s.guide));
        }
    }
    for a in m.accounts.iter().filter(|a| !HOWS.contains(&a.how.as_str())) {
        found.push(format!("账号 {}：how 只能写 {}", a.name, HOWS.join("、")));
    }
    if let Err(e) = guides(m, root) {
        found.push(format!("{e:#}"));
    }
    let known = features(root);
    let ids: BTreeSet<String> = crewforge_store::repo::Repo::open(root).and_then(|r| r.cases()).unwrap_or_default().into_iter().map(|c| c.id).collect();
    for (n, feature) in m.order.iter().enumerate() {
        if !known.contains(feature) || m.order[..n].contains(feature) {
            found.push(format!("order 里的 {feature} 不是 docs/用例/ 下的业务功能，或写了两次"));
        }
    }
    for (feature, on) in &m.cases {
        if !known.contains(feature) && !ids.contains(feature) {
            found.push(format!("cases 里的 {feature} 不是 docs/用例/ 下的业务功能，也不是用例编号"));
        }
        for s in on.iter().filter(|s| m.surface(s).is_none()) {
            found.push(format!("cases 里 {feature} 写的端 {s} 不在 surfaces 里"));
        }
        if on.is_empty() {
            found.push(format!("cases 里 {feature} 没写在哪个端测"));
        }
    }
    for name in m.skip.keys().filter(|n| !known.contains(n) && !ids.contains(*n)) {
        found.push(format!("skip 里的 {name} 不是 docs/用例/ 下的业务功能，也不是用例编号"));
    }
    // 远程环境要逐个说清测不测，不按“只有一个端”默认全测
    if m.surfaces.len() > 1 || m.remote {
        let left: Vec<&String> = known.iter().filter(|f| !m.cases.contains_key(*f) && !m.skip.contains_key(*f)).collect();
        if !left.is_empty() {
            found.push(format!("这些业务功能没写在哪个端测：{}", left.iter().map(|f| f.as_str()).collect::<Vec<_>>().join("、")));
        }
    }
    found
}

/// 两份独立整理的清单有哪些不同。只比影响“测不测、在哪测”的；端和环境叫什么、检查命令怎么写不算。
pub fn differences(a: &Manifest, b: &Manifest, names: (&str, &str)) -> Vec<String> {
    // 同一个地方：种类一样，网址的主机和端口一样；没有网址的只看种类和名字
    let place = |s: &Surface| {
        let at = s.url.split_once("://").map_or("", |(_, r)| r).split('/').next().unwrap_or_default();
        format!("{} {}", KINDS.iter().find(|k| k.0 == s.kind).map_or(s.kind.as_str(), |k| k.1), if at.is_empty() { &s.name } else { at })
    };
    let mut found = Vec::new();
    let mut lone = |what: &str, left: BTreeSet<String>, right: BTreeSet<String>| {
        found.extend(left.difference(&right).map(|x| format!("{what}{x}：只有{}写了", names.0)));
        found.extend(right.difference(&left).map(|x| format!("{what}{x}：只有{}写了", names.1)));
    };
    let places = |m: &Manifest| m.surfaces.iter().map(place).collect::<BTreeSet<_>>();
    let (pa, pb) = (places(a), places(b));
    lone("端 ", pa.clone(), pb.clone());
    // 只有一边写了的端已经列过，后面不重复说
    let both = |s: &&Surface| pa.contains(&place(s)) && pb.contains(&place(s));
    let how = |m: &Manifest| {
        m.surfaces
            .iter()
            .filter(both)
            .flat_map(|s| s.accounts.iter().filter_map(|n| m.accounts.iter().find(|x| x.name == *n)).map(|x| format!("{} 的账号怎么来（{}）", place(s), x.how)).collect::<Vec<_>>())
            .collect::<BTreeSet<_>>()
    };
    lone("", how(a), how(b));
    let start = |m: &Manifest| m.surfaces.iter().filter(both).filter(|s| m.environments.iter().any(|e| e.name == s.environment && !e.start.is_empty())).map(|s| format!("{} 怎么启动", place(s))).collect::<BTreeSet<_>>();
    lone("", start(a), start(b));
    let on = |m: &Manifest| m.cases.iter().flat_map(|(f, on)| on.iter().filter_map(|n| m.surface(n)).filter(both).map(|s| format!("{f} 在 {} 测", place(s))).collect::<Vec<_>>()).collect::<BTreeSet<_>>();
    lone("", on(a), on(b));
    let guides = |m: &Manifest| m.guides.iter().cloned().collect::<BTreeSet<_>>();
    lone("测试说明 ", guides(a), guides(b));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn made() -> serde_json::Value {
        json!({
            "environments": [{"name": "本地", "ready": [{"name": "首页", "http": "http://localhost:8088/"}], "start": ["./up.sh"]}],
            "surfaces": [
                {"name": "用户端", "kind": "web", "environment": "本地", "url": "http://localhost:8088/", "accounts": ["用户"]},
                {"name": "接口", "kind": "api", "environment": "本地", "url": "http://localhost:8000/v1"}
            ],
            "accounts": [{"name": "用户", "how": "register"}],
            "cases": {"退款": ["用户端"], "对账": ["接口"]}
        })
    }

    #[test]
    fn mistakes_are_named_before_anything_runs() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("docs/用例")).unwrap();
        for f in ["退款", "对账"] {
            std::fs::write(tmp.path().join(format!("docs/用例/{f}.md")), "").unwrap();
        }
        let check = |v: serde_json::Value| problems(&serde_json::from_value(v).unwrap(), tmp.path()).join("\n");
        assert_eq!(check(made()), "");
        let mut m = made();
        m["environments"][0]["ready"] = json!([{"name": "首页", "http": "http://shop.example.com/"}, {"name": "都写", "http": "http://localhost/", "command": "true"}]);
        m["surfaces"][0]["url"] = json!("http://localhost@evil.com/");
        m["surfaces"][1]["kind"] = json!("接口");
        m["surfaces"][1]["guide"] = json!("docs/没有.md");
        m["accounts"][0]["how"] = json!("问人");
        m["guides"] = json!(["../别处.md"]);
        m["cases"] = json!({"退款": ["后台"], "没有的": ["用户端"]});
        let said = check(m);
        for want in ["shop.example.com/ 不是本机", "都写", "用户端：url 要写本机地址", "kind 只能写", "docs/没有.md 不存在", "how 只能写", "端 后台 不在", "没有的 不是", "没写在哪个端测：对账", "../别处.md 要写仓库里的相对路径"] {
            assert!(said.contains(want), "{want}\n{said}");
        }
        let mut m = made();
        m["guides"] = json!(["没有的.md"]);
        assert!(check(m.clone()).contains("没有的.md 读不出来"));
        std::fs::write(tmp.path().join("说明.md"), "字".repeat(GUIDES_LIMIT)).unwrap();
        m["guides"] = json!(["说明.md"]);
        assert!(check(m).contains("超过"));
        for (url, local) in [("http://admin.localhost:8088/", true), ("http://[::1]:80/", true), ("http://127.0.0.1", true), ("http://localhost.evil.com/", false), ("ftp://localhost/", false), ("", false)] {
            assert_eq!(is_local(url), local, "{url}");
        }
    }

    #[test]
    fn a_remote_environment_is_https_web_only_and_says_what_it_leaves_out() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("docs/用例")).unwrap();
        for f in ["退款", "对账"] {
            std::fs::write(tmp.path().join(format!("docs/用例/{f}.md")), "").unwrap();
        }
        let good = json!({
            "remote": true,
            "environments": [{"name": "服务器", "ready": [{"name": "首页", "http": "https://shop.example.com/"}]}],
            "surfaces": [{"name": "用户端", "kind": "web", "environment": "服务器", "url": "https://shop.example.com/"}],
            "cases": {"退款": ["用户端"]},
            "skip": {"对账": "要查库"}
        });
        let check = |v: &serde_json::Value| problems(&serde_json::from_value(v.clone()).unwrap(), tmp.path()).join("\n");
        assert_eq!(check(&good), "");
        assert_eq!(serde_json::from_value::<Manifest>(good.clone()).unwrap().hosts(), ["shop.example.com"]);
        let mut bad = good.clone();
        bad["surfaces"][0]["url"] = json!("http://shop.example.com/");
        bad["environments"][0]["ready"][0] = json!({"name": "远程命令", "command": "ssh shop true"});
        bad["skip"] = json!({});
        let said = check(&bad);
        for want in ["url 要写本机或 https地址", "只能用 http 检查", "没写在哪个端测：对账"] {
            assert!(said.contains(want), "{want}\n{said}");
        }
        for name in ["", "本机", "a/b", "../x", " 前后空格 "] {
            assert!(check_name(name).is_err(), "{name:?}");
        }
        assert!(check_name("测试服务器").is_ok());
    }

    #[test]
    fn a_case_says_where_it_is_tested_or_follows_its_feature() {
        let m: Manifest = serde_json::from_value(made()).unwrap();
        assert_eq!(m.places("退款", "C-退款-001", &[]), ["用户端"]);
        assert_eq!(m.places("退款", "C-退款-001", &["接口".into()]), ["接口"]);
        assert!(m.places("新功能", "C-新功能-001", &[]).is_empty(), "不猜");
        let mut single = m.clone();
        single.cases.insert("C-退款-002".into(), vec!["接口".into()]);
        assert_eq!((single.places("退款", "C-退款-002", &[]), single.places("退款", "C-退款-001", &[])), (vec!["接口".to_string()], vec!["用户端".to_string()]), "个别用例单独写");
        let mut one = m.clone();
        one.surfaces.truncate(1);
        assert_eq!(one.places("新功能", "C-新功能-001", &[]), ["用户端"], "只有一个端不用写");
    }

    #[test]
    fn only_what_changes_where_things_are_tested_is_compared() {
        let a: Manifest = serde_json::from_value(made()).unwrap();
        let mut v = made();
        v["surfaces"][0]["name"] = json!("前台网页");
        v["cases"]["退款"] = json!(["前台网页"]);
        v["environments"][0]["name"] = json!("整套");
        v["surfaces"][0]["environment"] = json!("整套");
        v["surfaces"][1]["environment"] = json!("整套");
        assert_eq!(differences(&a, &serde_json::from_value(v.clone()).unwrap(), ("甲", "乙")), Vec::<String>::new(), "叫法不同不算");
        v["surfaces"].as_array_mut().unwrap().push(json!({"name": "手机", "kind": "mobile", "environment": "整套"}));
        v["accounts"][0]["how"] = json!("login");
        v["cases"]["对账"] = json!(["前台网页"]);
        v["guides"] = json!(["docs/操作要领.md"]);
        let said = differences(&a, &serde_json::from_value(v).unwrap(), ("甲", "乙")).join("\n");
        for want in ["端 手机应用 手机：只有乙写了", "网页 localhost:8088 的账号怎么来（login）：只有乙写了", "对账 在 后端接口 localhost:8000 测：只有甲写了", "对账 在 网页 localhost:8088 测：只有乙写了", "测试说明 docs/操作要领.md：只有乙写了"] {
            assert!(said.contains(want), "{want}\n{said}");
        }
    }
}
