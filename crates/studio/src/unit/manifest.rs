//! 测试清单 `unit-tests.json`：框架认不出来的项目约定（环境变量、跳过、重跑），和没有内置配方的框架怎么列、怎么跑。
//! 见 docs/design-test-runner.md 第 3 节。

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

pub const FILE: &str = "unit-tests.json";
/// 有内置配方的框架
pub const BUILT_IN: &[&str] = &["maven", "cargo", "go", "pytest", "vitest"];
/// 准备内置、现在还不能逐条跑的：清单里可以先写上
pub const LATER: &[&str] = &["flutter"];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// 从哪个旧脚本整理来的；脚本改了要重新核对
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<From>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<Env>,
    pub suites: Vec<Suite>,
    /// 旧脚本里不是测试的检查，切换合并前的检查时用
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<Check>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct From {
    pub script: String,
    /// 当时的内容（git 对象编号）；由系统写
    #[serde(default)]
    pub version: String,
}

/// 运行前现取的环境变量。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Env {
    pub name: String,
    pub command: String,
    /// 不写进任何记录，输出里出现就遮掉
    #[serde(default)]
    pub secret: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub name: String,
    pub command: String,
}

/// 一套测试：一种框架加一个目录。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Suite {
    pub name: String,
    /// 内置配方的名字；没有内置的留空，写下面的 list、one、group、results
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub framework: String,
    #[serde(default = "here")]
    pub dir: String,
    /// 启动框架的程序，和默认的不同才写（如 ["uv", "run", "pytest"]）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub program: Vec<String>,
    /// 每次都带的参数（如 maven 的 -o）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// 运行前要做的（装依赖等）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prepare: Vec<String>,
    /// 登记过、不跑的：`类` 或 `类#测试`
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
    /// 登记过、失败可以重跑几次的类
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub retry: BTreeMap<String, u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub only_when_changed: Vec<String>,
    /// 列出全部测试
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list: Option<Listing>,
    /// 跑一条、跑一个文件：程序和参数各是一项，里面的 {group} {name} {name_re} {report} 由系统填
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub one: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub group: Vec<String>,
    /// 命令不出 JUnit 报告时，怎么从输出里认结果
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub results: Option<Reading>,
}

fn here() -> String {
    ".".into()
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listing {
    pub command: Vec<String>,
    /// Python 正则，命名组 group（文件或类，可以没有）和 name
    pub pattern: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reading {
    /// Python 正则，命名组 group（可以没有）、name、result
    pub pattern: String,
    pub passed: Vec<String>,
    #[serde(default)]
    pub skipped: Vec<String>,
}

impl Suite {
    /// 能不能逐条跑。
    pub fn supported(&self) -> bool {
        BUILT_IN.contains(&self.framework.as_str()) || (self.framework.is_empty() && self.list.is_some() && !self.one.is_empty())
    }
}

/// 项目里的清单；还没有是 None。
pub fn load(root: &Path) -> Result<Option<Manifest>> {
    match std::fs::read_to_string(root.join(FILE)) {
        Ok(text) => Ok(Some(serde_json::from_str(&text).with_context(|| format!("{FILE} 格式有误"))?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("无法读取 {FILE}")),
    }
}

/// `类#测试` 里的类名，不带包名。
pub fn class_of(entry: &str) -> &str {
    entry.split('#').next().unwrap_or(entry).rsplit('.').next().unwrap_or(entry)
}

/// 两种写法指的是不是同一个文件或类。Maven 的类名可以不带包名，别的框架要写全。
pub fn same_group(framework: &str, a: &str, b: &str) -> bool {
    if framework == "maven" { class_of(a) == class_of(b) } else { a == b }
}

/// 一条登记里最能认出它的部分：Maven 是类名，别的是测试名（没写到测试就是文件名）。
fn last_of<'a>(framework: &str, entry: &'a str) -> &'a str {
    if framework == "maven" {
        return class_of(entry);
    }
    if framework == "vitest" {
        // 测试名里常有斜杠和冒号，只按 # 分
        return entry.split_once('#').map_or(entry, |(_, name)| name.rsplit(" > ").next().unwrap_or(name));
    }
    let tail = entry.rsplit(['#', '/', ':']).next().unwrap_or(entry);
    if tail.is_empty() { entry } else { tail }
}

/// 不运行就看得出来的问题。
pub fn problems(manifest: &Manifest, root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    if manifest.suites.is_empty() {
        found.push("suites 是空的，没有写任何一套测试".into());
    }
    if let Some(from) = &manifest.from {
        if !root.join(&from.script).is_file() {
            found.push(format!("from.script 写的 {} 不存在", from.script));
        }
    }
    for env in &manifest.env {
        if env.name.is_empty() || !env.name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || env.command.trim().is_empty() {
            found.push(format!("env 里的 {:?} 要有合法的变量名和取值命令", env.name));
        }
    }
    // 跳过和重跑只能是门禁配置里登记过、经人同意的
    let gates: Value = std::fs::read_to_string(root.join("quality-gates.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let registered: String = gates["skips"].as_array().into_iter().flatten().map(|s| format!("{} {}\n", s["path"].as_str().unwrap_or_default(), s["reason"].as_str().unwrap_or_default())).collect();
    let mut names = Vec::new();
    for s in &manifest.suites {
        let mut wrong = |what: String| found.push(format!("{}：{what}", s.name));
        if s.name.trim().is_empty() || names.contains(&&s.name) {
            wrong("name 要写，而且不能重复".into());
        }
        names.push(&s.name);
        if s.dir.starts_with('/') || s.dir.split('/').any(|p| p == "..") || !root.join(&s.dir).is_dir() {
            wrong(format!("dir 写的 {} 不是项目里的目录", s.dir));
        }
        if !s.framework.is_empty() && !BUILT_IN.contains(&s.framework.as_str()) && !LATER.contains(&s.framework.as_str()) {
            wrong(format!("framework 只能写 {}；别的框架留空，改写 list、one、results", [BUILT_IN, LATER].concat().join("、")));
        }
        if s.framework.is_empty() {
            if s.list.as_ref().is_none_or(|l| l.command.is_empty() || !l.pattern.contains("(?P<name>")) {
                wrong("没有内置配方的框架要写 list：command 和带 (?P<name>…) 的 pattern".into());
            }
            if !s.one.iter().any(|a| a.contains("{name}") || a.contains("{name_re}")) {
                wrong("没有内置配方的框架要写 one，里面用 {name}（框架按正则匹配名字的用 {name_re}）指出跑哪条".into());
            }
            if s.results.is_none() && !s.one.iter().any(|a| a.contains("{report}")) {
                wrong("one 里没有 {report}（JUnit 报告写到哪），就要写 results 说明怎么从输出里认结果".into());
            }
            if s.results.as_ref().is_some_and(|r| !r.pattern.contains("(?P<name>") || !r.pattern.contains("(?P<result>") || r.passed.is_empty()) {
                wrong("results 的 pattern 要有 (?P<name>…) 和 (?P<result>…)，passed 写哪些字样算通过".into());
            }
        }
        for entry in s.exclude.iter().chain(s.retry.keys()) {
            if !registered.contains(last_of(&s.framework, entry)) {
                wrong(format!("跳过或重跑的 {entry} 没有在 quality-gates.json 的 skips 里登记，不能写"));
            }
        }
    }
    found
}
