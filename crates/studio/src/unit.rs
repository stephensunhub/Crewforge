//! 单元测试由 Crewforge 直接驱动：列出有哪些测试，单独跑一条、一个文件、一个模块，逐条记结果。
//!
//! 每种框架只要回答：怎么列、怎么跑一条、结果在哪看。常用的有内置配方（[`maven`]），别的写在测试清单里，不用改这里。
//! 见 docs/design-test-runner.md。合并前的检查还没有改用它（第 3 步）。

mod compare;
pub mod manifest;
mod maven;
mod native;
mod report;

use crate::flow::{self, Observer};
use crate::progress::Tracker;
use crate::role::Role;
use crate::session::{self, Approver, Mode, REVIEW, Request, UNIT_PICK, git, prepare_worktree};
use crate::turn::{self, Queue};
use anyhow::{Context, Result, bail};
use crewforge_store::app::{AppData, Event, Project};
use manifest::{Manifest, Suite};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub const PASSED: &str = "通过";
pub const FAILED: &str = "失败";
pub const SKIPPED: &str = "跳过";
/// 第一次没过、重跑过了（只有登记过的类会重跑）
pub const FLAKY: &str = "重跑后通过";

const DRAFTED: &str = "unit_drafted";
pub(crate) const DRAFT_FAILED: &str = "unit_draft_failed";
const ENABLED: &str = "unit_enabled";
const REFUSED: &str = "unit_refused";
const RAN: &str = "unit_ran";
const DRAFT_ATTEMPTS: usize = 3;
const LIMIT: Duration = Duration::from_secs(6 * 3600);

/// 列出来的一个测试文件或类。
#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    pub module: String,
    pub group: String,
    pub tests: Vec<String>,
}

/// 跑什么：`name` 空是整个文件，`group` 也空是整个模块。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Pick {
    pub suite: String,
    #[serde(default)]
    pub module: String,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub name: String,
    /// 不指哪一处，由系统在全部测试里挑；这时上面几项都不用写
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only: Option<Only>,
    /// 在哪个需求（001）或对话（v1）的工作区里跑；空是项目主目录
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub workspace: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Only {
    /// 没通过的
    Failed,
    /// 改动影响到的，和还没跑过的（在需求的工作区里，是这个需求影响到的）
    Changed,
}

/// 一个模块里要跑的：文件和其中的几条（空是整个文件）；一个文件都没写是整个模块。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Job {
    pub module: String,
    pub groups: Vec<(String, Vec<String>)>,
}

impl Job {
    fn of(pick: &Pick) -> Self {
        let names = if pick.name.is_empty() { Vec::new() } else { vec![pick.name.clone()] };
        // 没有“文件”的框架，指名的测试 group 是空的
        let groups = if pick.group.is_empty() && names.is_empty() { Vec::new() } else { vec![(pick.group.clone(), names)] };
        Self { module: pick.module.clone(), groups }
    }
}

pub struct Batch {
    pub argv: Vec<String>,
}

/// 一条测试最近一次的结果，存在应用数据目录。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Saved {
    result: String,
    at: i64,
    ms: u64,
    #[serde(default)]
    message: String,
}

type Results = BTreeMap<String, Saved>;

fn key(suite: &str, module: &str, group: &str, name: &str) -> String {
    [suite, module, group, name].join("\u{1f}")
}

/// 主目录和每个工作区各记各的：代码不同，结果不能混。
fn results_path(app: &AppData, project: &Project, workspace: &str) -> PathBuf {
    let name = if workspace.is_empty() { project.id.clone() } else { format!("{}@{workspace}", project.id) };
    app.root().join("unit").join(format!("{name}.json"))
}

fn read_results(app: &AppData, project: &Project, workspace: &str) -> Results {
    // 坏了或没有就当没跑过，重跑就有
    std::fs::read_to_string(results_path(app, project, workspace)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn write_results(app: &AppData, project: &Project, workspace: &str, results: &Results) -> Result<()> {
    let path = results_path(app, project, workspace);
    std::fs::create_dir_all(path.parent().context("无效的路径")?)?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_string(results)?)?;
    Ok(std::fs::rename(tmp, path)?)
}

fn millis(t: SystemTime) -> i64 {
    t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

// ---- 看 ----

#[derive(Debug, Clone, Serialize)]
pub struct TestView {
    pub name: String,
    /// 通过 | 失败 | 跳过 | 重跑后通过；没跑过是空
    pub result: String,
    pub at: i64,
    pub ms: u64,
    pub message: String,
    /// 跑过之后代码又改了
    pub stale: bool,
    /// 登记过、跑整个文件时会跳过
    pub excluded: bool,
    /// 改动影响到、还没重跑，或还没跑过
    pub affected: bool,
    /// 在需求的工作区里，这个模块没改过，沿用主目录的结果
    pub inherited: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupView {
    pub group: String,
    pub tests: Vec<TestView>,
    /// 在需求的工作区里，这个模块没改过
    pub untouched: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModuleView {
    pub module: String,
    pub groups: Vec<GroupView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SuiteView {
    pub name: String,
    pub framework: String,
    /// 现在还不能逐条跑
    pub supported: bool,
    pub modules: Vec<ModuleView>,
    /// 正在后台更新列表，现在显示的是上次的
    pub listing: bool,
    /// 列不出来的原因
    pub error: String,
    /// 在需求的工作区里，这一套的代码有没有改过；主目录总是 true
    pub touched: bool,
}

/// 能在哪里跑：主目录之外，还没结束的需求和对话。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Place {
    pub workspace: String,
    pub label: String,
}

pub async fn places(app: &AppData, project: &Project) -> Result<Vec<Place>> {
    let mut found = Vec::new();
    let has = |w: &str| crate::files::root_of(app.root(), project, w).is_ok();
    for r in flow::list(app.root(), project)? {
        if ![flow::DONE, flow::DIVIDED, flow::WITHDRAWN].contains(&r.status.as_str()) && has(&r.id) {
            found.push(Place { label: format!("需求 {} {}", r.id, r.name), workspace: r.id });
        }
    }
    // 对话合并之后还开着，没有新改动就和主目录一样，不用列
    if let Some(chat) = crate::vibe::open(app, project)?.filter(|c| has(c)) {
        if !changed_files(app, project, &chat).await?.is_empty() {
            found.push(Place { label: format!("对话 {chat}"), workspace: chat });
        }
    }
    Ok(found)
}

/// 工作区和主分支现在的代码有哪些文件不同，含没提交的和新文件。
async fn changed_files(app: &AppData, project: &Project, workspace: &str) -> Result<Vec<String>> {
    let root = crate::files::root_of(app.root(), project, workspace)?;
    let base = git(&project.path, &["rev-parse", "HEAD"]).await?;
    let diff = git(&root, &["diff", "--name-only", "--no-renames", &base]).await?;
    let new = git(&root, &["ls-files", "--others", "--exclude-standard"]).await?;
    Ok(diff.lines().chain(new.lines()).map(str::to_string).collect())
}

/// 在需求或对话的工作区里看：代码在哪，和主分支有哪些不同。
struct Branch {
    root: PathBuf,
    changed: Vec<String>,
}

impl Branch {
    async fn open(app: &AppData, project: &Project, workspace: &str) -> Result<Option<Self>> {
        if workspace.is_empty() {
            return Ok(None);
        }
        Ok(Some(Self { root: crate::files::root_of(app.root(), project, workspace)?, changed: changed_files(app, project, workspace).await? }))
    }

    /// 这一套的目录里改过的文件，相对这个目录。
    fn inside(&self, suite: &Suite) -> Vec<&str> {
        let dir = suite.dir.trim_start_matches("./").trim_end_matches('/');
        self.changed.iter().filter_map(|f| if dir == "." || dir.is_empty() { Some(f.as_str()) } else { f.strip_prefix(dir)?.strip_prefix('/') }).collect()
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct View {
    /// 项目里已经有测试清单
    pub ready: bool,
    pub suites: Vec<SuiteView>,
    /// 架构师起草、等你确认的清单
    pub draft: Option<Manifest>,
    /// 草稿和测试独立写的那份比对的结果；旧草稿没有比对过是 None
    pub compared: Option<Compared>,
    /// 起草或验证没成的原因
    pub error: String,
    /// 项目接了单元测试；还没搭骨架的新项目没有测试框架，整理不出清单
    pub wired: bool,
    /// 清单从它整理来的脚本之后又改过
    pub script_changed: String,
    /// 最近一次运行：跑了什么、结果
    pub last: Option<Last>,
}

/// 两份独立整理的清单比对的结果。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Compared {
    /// 架构师核对之后仍不一致的
    pub left: Vec<String>,
    /// 架构师逐条核对的说明；一开始就一致是空
    pub explained: String,
    /// 测试没能独立写出来的原因
    pub missing: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Last {
    pub at: i64,
    pub ok: bool,
    pub summary: String,
    pub detail: String,
}

fn events_of(app: &AppData, project: &Project) -> Result<Vec<Event>> {
    Ok(app.events()?.events.into_iter().filter(|e| e.project_id.as_deref() == Some(project.id.as_str()) && e.kind.starts_with("unit_")).collect())
}

pub async fn view(app: &AppData, project: &Project) -> Result<View> {
    view_in(app, project, "").await
}

/// `workspace` 空是主目录；否则看这个需求或对话的代码，没改过的模块沿用主目录的结果。
pub async fn view_in(app: &AppData, project: &Project, workspace: &str) -> Result<View> {
    let branch = Branch::open(app, project, workspace).await?;
    let events = events_of(app, project)?;
    let text = |e: &Event, k: &str| e.data[k].as_str().unwrap_or_default().to_string();
    let mut view = View { wired: crate::implement::unit_command(&project.path).ok().flatten().is_some(), ..Default::default() };
    // 起草之后还没启用的才要确认；启用没成的，草稿还在，附上原因
    let step = events.iter().rev().find(|e| [DRAFTED, DRAFT_FAILED, ENABLED, REFUSED].contains(&e.kind.as_str()));
    if let Some(e) = step.filter(|e| e.kind != ENABLED && branch.is_none()) {
        view.error = text(e, "error");
        let drafted = events.iter().rev().take_while(|e| e.kind != ENABLED).find(|e| e.kind == DRAFTED);
        view.draft = drafted.and_then(|e| serde_json::from_value(e.data["manifest"].clone()).ok());
        view.compared = drafted.and_then(|e| serde_json::from_value(e.data["compared"].clone()).ok());
    }
    view.last = events.iter().rev().find(|e| e.kind == RAN && e.data["pick"]["workspace"].as_str().unwrap_or_default() == workspace).map(|e| Last { at: e.at, ok: e.data["ok"] == true, summary: text(e, "summary"), detail: text(e, "detail") });
    let manifest = match manifest::load(branch.as_ref().map_or(&project.path, |b| &b.root)) {
        Ok(Some(m)) => m,
        Ok(None) => {
            if branch.is_some() {
                view.error = "这个分支里还没有测试清单：它是在主分支启用清单之前建的。需求下次开始实施或合并前会并入主分支，之后就有了。".into();
            }
            return Ok(view);
        }
        Err(e) => {
            view.error = format!("{e:#}");
            return Ok(view);
        }
    };
    view.ready = true;
    if let Some(from) = manifest.from.as_ref().filter(|_| branch.is_none()) {
        if script_version(project, &from.script).await != from.version {
            view.script_changed = from.script.clone();
        }
    }
    let main = read_results(app, project, "");
    let own = branch.as_ref().map(|b| (b, read_results(app, project, workspace)));
    for suite in &manifest.suites {
        view.suites.push(suite_view(project, suite, &main, own.as_ref().map(|(b, r)| (*b, r))).await);
    }
    Ok(view)
}

async fn script_version(project: &Project, script: &str) -> String {
    git(&project.path, &["hash-object", "--", script]).await.unwrap_or_default()
}

/// `own`：在工作区里看时，它的代码和它自己的结果。
async fn suite_view(project: &Project, suite: &Suite, main: &Results, own: Option<(&Branch, &Results)>) -> SuiteView {
    let results = own.map_or(main, |(_, r)| r);
    let mut view = SuiteView { name: suite.name.clone(), framework: suite.framework.clone(), supported: suite.supported(), modules: Vec::new(), listing: false, error: String::new(), touched: own.is_none_or(|(b, _)| !b.inside(suite).is_empty()) };
    if !view.supported {
        return view;
    }
    let dir = listing_dir(project, suite, own.map(|(b, _)| b));
    let (listed, error, stale) = listed_now(suite, &dir).await;
    view.error = error;
    view.listing = stale;
    let changed = last_changes(suite, &dir, &listed).await;
    // 需求改到的模块，连同用到它们的
    let touched: Option<BTreeSet<String>> = own.map(|(b, _)| {
        let files = b.inside(suite);
        let names: BTreeSet<String> = listed.iter().map(|l| l.module.clone()).collect();
        if suite.framework != "maven" {
            return if files.is_empty() { BTreeSet::new() } else { names };
        }
        let direct = |m: &String| files.iter().any(|f| m.is_empty() || f.strip_prefix(m.as_str()).is_some_and(|r| r.starts_with('/')));
        maven::depends(&dir, &maven::modules(&dir)).into_iter().filter(|(_, used)| used.iter().any(direct)).map(|(m, _)| m).collect()
    });
    let mut modules: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();
    for l in listed {
        modules.entry(l.module).or_default().insert(l.group, l.tests);
    }
    // 继承来的测试源码里看不出，跑过才知道
    for k in results.keys().chain(main.keys()) {
        let parts: Vec<&str> = k.split('\u{1f}').collect();
        let [s, m, g, n] = parts[..] else { continue };
        if s == suite.name {
            if let Some(tests) = modules.get_mut(m).and_then(|groups| groups.get_mut(g)) {
                if !tests.iter().any(|t| t == n) {
                    tests.push(n.into());
                }
            }
        }
    }
    for (module, groups) in modules {
        let since = changed.get(&module).copied().unwrap_or(0);
        let same = touched.as_ref().is_some_and(|t| !t.contains(&module));
        let groups = groups
            .into_iter()
            .map(|(group, tests)| {
                let tests = tests
                    .into_iter()
                    .map(|name| {
                        let k = key(&suite.name, &module, &group, &name);
                        let mine = results.get(&k).cloned().unwrap_or_default();
                        let excluded = is_excluded(suite, &group, &name);
                        // 没改过的模块和主目录的代码一样：谁跑得晚用谁的，都没跑过也不算这个需求影响到的
                        let theirs = if same { main.get(&k).cloned().unwrap_or_default() } else { Saved::default() };
                        let inherited = same && theirs.at >= mine.at;
                        let saved = if inherited { theirs } else { mine };
                        let stale = !same && saved.at > 0 && saved.at < since;
                        TestView { stale, affected: !excluded && !same && (stale || saved.result.is_empty()), inherited: inherited && saved.at > 0, result: saved.result, at: saved.at, ms: saved.ms, message: saved.message, excluded, name }
                    })
                    .collect();
                GroupView { group, tests, untouched: same }
            })
            .collect();
        view.modules.push(ModuleView { module, groups });
    }
    view
}

fn is_excluded(suite: &Suite, group: &str, name: &str) -> bool {
    suite.exclude.iter().any(|e| {
        let (g, n) = e.split_once('#').map_or((e.as_str(), None), |(g, n)| (g, Some(n)));
        manifest::same_group(&suite.framework, g, group) && n.is_none_or(|n| n == name)
    })
}

/// 每个模块（连同它用到的模块）的文件最近一次改动的时间。
async fn last_changes(suite: &Suite, dir: &Path, listed: &[Listed]) -> HashMap<String, i64> {
    let modules: Vec<String> = listed.iter().map(|l| l.module.clone()).collect::<BTreeSet<_>>().into_iter().collect();
    let files = git(dir, &["ls-files", "--cached", "--others", "--exclude-standard"]).await.unwrap_or_default();
    let stamps: Vec<(&str, i64)> = files.lines().filter_map(|f| Some((f, millis(dir.join(f).metadata().ok()?.modified().ok()?)))).collect();
    // 只有 Maven 的模块名就是目录；别的看整套的目录
    let newest = |m: &str| stamps.iter().filter(|(f, _)| m.is_empty() || suite.framework != "maven" || f.strip_prefix(m).is_some_and(|r| r.starts_with('/'))).map(|(_, t)| *t).max().unwrap_or(0);
    let own: HashMap<&String, i64> = modules.iter().map(|m| (m, newest(m))).collect();
    let depends = if suite.framework == "maven" { maven::depends(dir, &maven::modules(dir)) } else { BTreeMap::new() };
    modules.iter().map(|m| (m.clone(), depends.get(m).into_iter().flatten().chain([m]).map(|d| own.get(d).copied().unwrap_or_else(|| newest(d))).max().unwrap_or(0))).collect()
}

/// 上次列出来的。除了 Maven（扫源码，很快），列测试要运行命令、多半还要编译，所以页面先用上次的，后台再更新。
#[derive(Clone, Default)]
struct Known {
    /// 列的时候项目文件的样子；变了就要重新列
    stamp: i64,
    listed: Vec<Listed>,
    error: String,
}

type Key = (PathBuf, String);
static KNOWN: std::sync::LazyLock<std::sync::Mutex<HashMap<Key, Known>>> = std::sync::LazyLock::new(Default::default);
static LISTING: std::sync::LazyLock<std::sync::Mutex<BTreeSet<Key>>> = std::sync::LazyLock::new(Default::default);

fn known_key(suite: &Suite, dir: &Path) -> Key {
    (dir.to_path_buf(), format!("{:?}{:?}{:?}{:?}", suite.framework, suite.program, suite.args, suite.list))
}

async fn stamp(dir: &Path) -> i64 {
    let files = git(dir, &["ls-files", "--cached", "--others", "--exclude-standard"]).await.unwrap_or_default();
    files.lines().filter_map(|f| Some(millis(dir.join(f).metadata().ok()?.modified().ok()?))).max().unwrap_or(0) + files.lines().count() as i64
}

/// 页面用：（列表，没列成的原因，是不是要更新）。
async fn listed_now(suite: &Suite, dir: &Path) -> (Vec<Listed>, String, bool) {
    if suite.framework == "maven" {
        return (maven::list(dir), String::new(), false);
    }
    let now = stamp(dir).await;
    match KNOWN.lock().unwrap().get(&known_key(suite, dir)) {
        Some(k) => (k.listed.clone(), k.error.clone(), k.stamp != now),
        None => (Vec::new(), String::new(), true),
    }
}

/// 列测试看哪个目录：这一套没改过时用主目录的，工作区里多半还没装依赖。
fn listing_dir(project: &Project, suite: &Suite, branch: Option<&Branch>) -> PathBuf {
    match branch {
        Some(b) if suite.framework == "maven" || !b.inside(suite).is_empty() => b.root.join(&suite.dir),
        _ => project.path.join(&suite.dir),
    }
}

/// 把过时的列表重新列一遍；页面看到 `listing` 时由宿主在后台调。返回有没有更新（正在列的不重复列）。
pub async fn refresh(app: &AppData, project: &Project, workspace: &str) -> Result<bool> {
    let branch = Branch::open(app, project, workspace).await?;
    let root = branch.as_ref().map_or(&project.path, |b| &b.root);
    let Some(manifest) = manifest::load(root)? else { return Ok(false) };
    let mut done = false;
    for suite in manifest.suites.iter().filter(|s| s.supported() && s.framework != "maven") {
        let dir = listing_dir(project, suite, branch.as_ref());
        if !listed_now(suite, &dir).await.2 {
            continue;
        }
        let key = known_key(suite, &dir);
        if !LISTING.lock().unwrap().insert(key.clone()) {
            continue;
        }
        // 编译可能要用到清单里的环境变量；取不到也先试着列
        let envs = environment(root, &manifest).await.map(|(all, _)| all).unwrap_or_default();
        let _ = list(suite, &dir, &envs).await;
        LISTING.lock().unwrap().remove(&key);
        done = true;
    }
    Ok(done)
}

/// 现在就列，并记下来。
async fn list(suite: &Suite, dir: &Path, envs: &[(String, String)]) -> Result<Vec<Listed>> {
    if suite.framework == "maven" {
        return Ok(maven::list(dir));
    }
    // 先记文件的样子再列：列的过程中又改了的，下次还会再列
    let stamp = stamp(dir).await;
    let found = native::list(suite, dir, envs).await;
    let mut known = KNOWN.lock().unwrap();
    let entry = known.entry(known_key(suite, dir)).or_default();
    entry.stamp = stamp;
    match &found {
        Ok(listed) => {
            entry.listed = listed.clone();
            entry.error.clear();
        }
        // 比如正改到一半、编译不过：留着上次的列表，写明没更新成
        Err(e) => entry.error = format!("列表没更新成：{e:#}"),
    }
    found
}

// ---- 跑 ----

/// 每出来一行输出就调用，用来看跑到哪了。
type OnLine<'a> = &'a (dyn Fn(&str) + Sync);

/// 一次运行看到的。
struct Ran {
    seen: Vec<(String, String, String, Saved)>,
    /// 没跑成的原因
    not_run: String,
    detail: String,
}

/// 现取环境变量；返回（全部，要遮掉的值）。
async fn environment(root: &Path, manifest: &Manifest) -> Result<(Vec<(String, String)>, Vec<String>)> {
    let (mut all, mut hidden) = (Vec::new(), Vec::new());
    for env in &manifest.env {
        let out = crewforge_engine::command::run(root, &env.command, Duration::from_secs(60)).await?;
        let missing = crate::import::baseline::not_running(&out.text);
        if !missing.is_empty() {
            bail!("取 {} 时发现要先启动 {}", env.name, missing.join("、"));
        }
        let value = out.text.trim().to_string();
        // 不把输出写进报错：里面可能就是密码
        if out.code != Some(0) || value.is_empty() {
            bail!("取不到环境变量 {}（{}）", env.name, env.command);
        }
        if env.secret {
            hidden.push(value.clone());
        }
        all.push((env.name.clone(), value));
    }
    Ok((all, hidden))
}

fn mask(text: &str, hidden: &[String]) -> String {
    hidden.iter().filter(|h| h.len() >= 3).fold(text.to_string(), |t, h| t.replace(h.as_str(), "***"))
}

async fn execute(root: &Path, project_id: &str, thread: &str, manifest: &Manifest, suite: &str, jobs: &[Job], on_line: OnLine<'_>) -> Result<Ran> {
    let suite = manifest.suites.iter().find(|s| s.name == suite).with_context(|| format!("测试清单里没有“{suite}”"))?;
    if !suite.supported() {
        bail!("“{}”现在还不能逐条跑", suite.name);
    }
    let dir = root.join(&suite.dir);
    let (_stoppable, signal) = session::Stoppable::register(project_id, thread);
    let started = millis(SystemTime::now());
    let work = async {
        let (envs, hidden) = environment(root, manifest).await?;
        for command in &suite.prepare {
            let out = crewforge_engine::command::run(&dir, command, LIMIT).await?;
            if out.code != Some(0) {
                bail!("准备步骤没成（{command}）：\n{}", mask(&crate::implement::tail(&out.text), &hidden));
            }
        }
        let mut all = Ran { seen: Vec::new(), not_run: String::new(), detail: String::new() };
        for job in jobs {
            let ran = if suite.framework == "maven" { run_maven(suite, &dir, job, &envs, &hidden, on_line).await? } else { run_native(suite, &dir, job, &envs, &hidden, on_line).await? };
            all.seen.extend(ran.seen);
            for (to, from) in [(&mut all.not_run, ran.not_run), (&mut all.detail, ran.detail)] {
                if !from.is_empty() {
                    *to = if to.is_empty() { from } else { format!("{to}\n{from}") };
                }
            }
        }
        // 按开始的时间记：跑的过程中改了代码的，照样标成改过没再跑
        all.seen.iter_mut().for_each(|(_, _, _, s)| s.at = started);
        Ok(all)
    };
    tokio::select! {
        biased;
        _ = signal.notified() => bail!("{}", session::STOPPED),
        ran = work => ran,
    }
}

fn saved(seen: &report::Seen, hidden: &[String]) -> Saved {
    let result = match seen.result.as_str() {
        "passed" => PASSED,
        "skipped" => SKIPPED,
        "flaky" => FLAKY,
        _ => FAILED,
    };
    Saved { result: result.into(), at: millis(SystemTime::now()), ms: seen.ms, message: mask(&seen.message, hidden) }
}

/// 同一条跑了几组参数的合成一个结果：有一组没过就算没过。
fn combine(all: &mut Vec<(String, String, String, Saved)>, group: String, module: String, name: String, one: Saved, variant: &str) {
    let rank = |r: &str| [SKIPPED, PASSED, FLAKY, FAILED].iter().position(|x| *x == r).unwrap_or(0);
    match all.iter_mut().find(|(m, g, n, _)| *m == module && *g == group && *n == name) {
        Some((_, _, _, old)) => {
            old.ms += one.ms;
            if rank(&one.result) > rank(&old.result) {
                old.result = one.result;
            }
            if !one.message.is_empty() {
                old.message = format!("{}{variant}：{}", if old.message.is_empty() { String::new() } else { format!("{}\n", old.message) }, one.message);
            }
        }
        None => all.push((module, group, name, one)),
    }
}

async fn run_maven(suite: &Suite, dir: &Path, job: &Job, envs: &[(String, String)], hidden: &[String], on_line: OnLine<'_>) -> Result<Ran> {
    let listed = maven::list(dir);
    let batches = maven::batches(suite, dir, &listed, job);
    if batches.is_empty() {
        bail!("没有找到要跑的测试：{} {}", suite.name, job.module);
    }
    let mut ran = Ran { seen: Vec::new(), not_run: String::new(), detail: String::new() };
    for batch in batches {
        let reports = maven::reports(dir, &job.module);
        let before = report::existing(&reports);
        let out = crewforge_engine::command::run_watched(dir, &batch.argv, envs, LIMIT, on_line).await?;
        let seen = report::junit(&reports, &before).await?;
        let mut any = false;
        for t in seen {
            let name = report::base(&t.name).to_string();
            // 指名跑几条时，报告里只该有它们；别的不是这次要的
            let named = job.groups.iter().find(|(g, _)| *g == t.group).map_or(job.groups.iter().all(|(_, n)| !n.is_empty()) && !job.groups.is_empty(), |(_, n)| !n.is_empty());
            if named && !job.groups.iter().any(|(_, n)| n.contains(&name)) {
                continue;
            }
            any = true;
            combine(&mut ran.seen, t.group.clone(), job.module.clone(), name, saved(&t, hidden), &t.name);
        }
        if out.code != Some(0) {
            let why = mask(&crate::implement::failures(&out.text), hidden);
            ran.detail = [ran.detail, why].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
            let missing = crate::import::baseline::not_running(&out.text);
            if !missing.is_empty() {
                ran.not_run = format!("要先启动 {}", missing.join("、"));
            } else if !any {
                ran.not_run = "没跑起来，多半是编译没通过".into();
            } else if !ran.seen.iter().any(|(_, _, _, s)| s.result == FAILED) {
                ran.not_run = "看到的测试都过了，但命令没有正常结束".into();
            }
        }
    }
    Ok(ran)
}

async fn run_native(suite: &Suite, dir: &Path, job: &Job, envs: &[(String, String)], hidden: &[String], on_line: OnLine<'_>) -> Result<Ran> {
    // 跑整个模块要知道它有哪些目标；没列过就现在列
    let known = if job.groups.is_empty() {
        match listed_now(suite, dir).await {
            (l, _, false) if !l.is_empty() => l,
            _ => list(suite, dir, envs).await?,
        }
    } else {
        Vec::new()
    };
    let mut ran = Ran { seen: Vec::new(), not_run: String::new(), detail: String::new() };
    for step in native::plan(suite, &known, job).with_context(|| format!("{} {}", suite.name, job.module))? {
        // 每一步一个报告文件，不会读到别的
        let report = native::report_file();
        let argv = native::command(suite, dir, &step, &report)?;
        let out = crewforge_engine::command::run_watched(dir, &argv, envs, LIMIT, on_line).await?;
        let mut seen = native::read(suite, dir, &step, &out.text, &report).await?;
        // 登记了可以重跑的：没过的那几条单独再跑，过了标出来
        for t in seen.iter_mut().filter(|t| t.result == "failed") {
            let again = suite.retry.get(&t.group).copied().unwrap_or(0);
            for _ in 0..again {
                let one = native::Step { module: step.module.clone(), group: t.group.clone(), names: vec![t.name.clone()] };
                let argv = native::command(suite, dir, &one, &report)?;
                let out = crewforge_engine::command::run_watched(dir, &argv, envs, LIMIT, on_line).await?;
                if native::read(suite, dir, &one, &out.text, &report).await?.iter().any(|x| x.result == "passed") {
                    t.result = "flaky".into();
                    break;
                }
            }
        }
        let failed = seen.iter().any(|t| t.result == "failed");
        let (none, settled) = (seen.is_empty(), !failed && seen.iter().any(|t| t.result == "flaky"));
        for t in seen {
            combine(&mut ran.seen, t.group.clone(), step.module.clone(), t.name.clone(), saved(&t, hidden), &t.name);
        }
        if out.code != Some(0) && !settled {
            let why = mask(&crate::implement::failures(&out.text), hidden);
            ran.detail = [std::mem::take(&mut ran.detail), why].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
            let missing = crate::import::baseline::not_running(&out.text);
            if !missing.is_empty() {
                ran.not_run = format!("要先启动 {}", missing.join("、"));
            } else if none {
                ran.not_run = format!("{} 没跑起来，多半是编译没通过", if step.group.is_empty() { &suite.name } else { label(&step.group) });
            } else if !failed {
                ran.not_run = "看到的测试都过了，但命令没有正常结束".into();
            }
        }
    }
    Ok(ran)
}

/// 用项目自己的命令跑整套时，顺带取回每条的结果。命令里跑了什么由项目定，只能事后看它新写了哪些报告：
/// Maven 会固定留下。Vitest 不留，但跑一遍只要几秒，由系统按清单再跑一次。别的框架只有总结果。
pub(crate) struct Whole {
    manifest: Manifest,
    /// 测试集、它的目录、模块、运行前就有的报告
    before: Vec<(String, PathBuf, String, report::Before)>,
    started: i64,
    again: Vec<(String, Result<Ran>)>,
}

impl Whole {
    /// 运行前调用。还没有测试清单，或清单有错（单元测试页会写明），是 None：不耽误跑整套。
    pub(crate) fn before(project: &Project) -> Option<Self> {
        let manifest = manifest::load(&project.path).ok().flatten()?;
        let mut before = Vec::new();
        for suite in manifest.suites.iter().filter(|s| s.framework == "maven") {
            let dir = project.path.join(&suite.dir);
            for module in maven::modules(&dir) {
                let had = report::existing(&maven::reports(&dir, &module));
                before.push((suite.name.clone(), dir.clone(), module, had));
            }
        }
        Some(Self { manifest, before, started: millis(SystemTime::now()), again: Vec::new() })
    }

    /// 整套跑完、还占着队时调用：不留报告的再跑一次。能停；没跑成不影响整套的结果，存结果时再说。
    pub(crate) async fn again(&mut self, project: &Project, thread: &str) {
        for suite in self.manifest.suites.iter().filter(|s| s.framework == "vitest") {
            let ran = execute(&project.path, &project.id, thread, &self.manifest, &suite.name, &[Job::default()], &|_| {}).await;
            self.again.push((suite.name.clone(), ran));
        }
    }

    /// 跑完后调用：记下新报告里每条的结果。
    pub(crate) async fn save(self, app: &AppData, project: &Project) -> Result<()> {
        let mut found = Vec::new();
        let mut hidden: Option<Result<Vec<String>>> = None;
        for (suite, dir, module, before) in &self.before {
            let seen = report::junit(&maven::reports(dir, module), before).await?;
            // 报错里可能带着密码：取得到才知道要遮什么，取不到就不留报错
            if hidden.is_none() && seen.iter().any(|t| !t.message.is_empty()) {
                hidden = Some(environment(&project.path, &self.manifest).await.map(|(_, h)| h));
            }
            let mut all = Vec::new();
            for mut t in seen {
                let hide: &[String] = match &hidden {
                    Some(Ok(h)) => h,
                    Some(Err(_)) => {
                        t.message.clear();
                        &[]
                    }
                    None => &[],
                };
                // 按开始的时间记：跑的过程中改了代码的，照样标成改过没再跑
                let one = Saved { at: self.started, ..saved(&t, hide) };
                combine(&mut all, t.group.clone(), module.clone(), report::base(&t.name).to_string(), one, &t.name);
            }
            found.push((suite, module, all));
        }
        // 读完报告再一次改好，期间单独跑的结果不会被盖掉
        let mut results = read_results(app, project, "");
        for (suite, module, all) in found {
            replace(&mut results, suite, module, &all);
        }
        let mut wrong = Vec::new();
        for (suite, ran) in &self.again {
            match ran {
                Ok(ran) => {
                    replace(&mut results, suite, "", &ran.seen);
                    if !ran.not_run.is_empty() {
                        wrong.push(format!("{suite}：{}\n{}", ran.not_run, ran.detail));
                    }
                }
                Err(e) => wrong.push(format!("{suite}：{e:#}")),
            }
        }
        write_results(app, project, "", &results)?;
        if !wrong.is_empty() {
            bail!("整套跑完了，但有的测试没取到每条的结果。{}", wrong.join("\n"));
        }
        Ok(())
    }
}

/// 整个文件重跑过：记下新结果，以前有、现在不在了的（改名、删掉）去掉。
fn replace(results: &mut Results, suite: &str, module: &str, seen: &[(String, String, String, Saved)]) {
    let done: BTreeSet<&str> = seen.iter().map(|(_, g, _, _)| g.as_str()).collect();
    results.retain(|k, _| {
        let p: Vec<&str> = k.split('\u{1f}').collect();
        !(p.len() == 4 && p[0] == suite && p[1] == module && done.contains(p[2]))
    });
    for (module, group, name, one) in seen {
        results.insert(key(suite, module, group, name), one.clone());
    }
}

/// 给人看的短名字：类名不带包名；路径只留文件名。
fn label(group: &str) -> &str {
    let file = group.rsplit('/').next().unwrap_or(group);
    let is_file = group.contains('/') || [".py", ".js", ".mjs", ".cjs", ".jsx", ".ts", ".mts", ".tsx", ".dart", ".rb", ".php"].iter().any(|x| group.ends_with(x));
    if is_file { file } else { manifest::class_of(group) }
}

fn described(pick: &Pick) -> String {
    match pick.only {
        Some(Only::Failed) => return "没通过的".into(),
        Some(Only::Changed) => return "改动影响到的和没跑过的".into(),
        None => {}
    }
    let class = label(&pick.group);
    match (pick.group.is_empty(), pick.name.is_empty()) {
        (_, false) => format!("{class}#{}", pick.name),
        (false, true) => class.to_string(),
        _ if pick.module.is_empty() => pick.suite.clone(),
        _ => pick.module.clone(),
    }
}

/// 没通过的，或改动影响到的（连同还没跑过的）有哪些，按测试集和模块归好；连同条数，说不准时是 0。登记过跳过的不算改动影响到的。
fn selected(view: &View, only: Only) -> (usize, Vec<(String, Vec<Job>)>) {
    let want = |t: &TestView| match only {
        Only::Failed => t.result == FAILED,
        Only::Changed => t.affected,
    };
    let (mut total, mut found, mut unknown) = (0, Vec::new(), false);
    for suite in view.suites.iter().filter(|s| s.supported) {
        let mut jobs = Vec::new();
        for module in &suite.modules {
            let (mut groups, mut all) = (Vec::new(), true);
            for g in &module.groups {
                let names: Vec<String> = g.tests.iter().filter(|t| want(t)).map(|t| t.name.clone()).collect();
                let whole = names.len() == g.tests.iter().filter(|t| !t.excluded || want(t)).count();
                total += names.len();
                if !names.is_empty() {
                    // 整个文件都要跑就不逐条列名字
                    groups.push((g.group.clone(), if whole { Vec::new() } else { names }));
                    all &= whole;
                } else if g.tests.is_empty() && only == Only::Changed && !g.untouched {
                    // 测试是继承来的，跑过才知道有哪些
                    groups.push((g.group.clone(), Vec::new()));
                } else if !whole || g.tests.is_empty() {
                    all = false;
                }
            }
            if !groups.is_empty() {
                jobs.push(Job { module: module.module.clone(), groups: if all { Vec::new() } else { groups } });
            }
        }
        // 从没列出来过（多半是依赖没装）：不能悄悄漏掉，整套跑，准备步骤会装好
        if only == Only::Changed && suite.touched && suite.modules.is_empty() && !suite.error.is_empty() {
            jobs.push(Job::default());
            unknown = true;
        }
        if !jobs.is_empty() {
            found.push((suite.name.clone(), jobs));
        }
    }
    (if unknown { 0 } else { total }, found)
}

/// 跑一条、一个文件、一个模块，或没通过的、改动影响到的，记下结果。测试没过不算出错；没跑成时原因记进事件，再交给调用方。
pub async fn run(app: &mut AppData, project: &Project, pick: &Pick, observer: &dyn Observer) -> Result<()> {
    let mut what = described(pick);
    // 中途没跑成的，前面已经跑完的照记
    let mut done: Vec<(String, Vec<Job>, Ran)> = Vec::new();
    let outcome: Result<()> = async {
        let root = crate::files::root_of(app.root(), project, &pick.workspace)?;
        let _turn = turn::wait(app.root(), &project.id, UNIT_PICK, Queue::Tests, observer).await?;
        let manifest = manifest::load(&root)?.context("这里还没有测试清单")?;
        let (expected, jobs) = match pick.only {
            None => (0, vec![(pick.suite.clone(), vec![Job::of(pick)])]),
            Some(only) => {
                // 刚写的测试也要算进去；列不出来的（编译不过）照上次的列表跑，跑的时候会报出来
                refresh(app, project, &pick.workspace).await?;
                let (n, jobs) = selected(&view_in(app, project, &pick.workspace).await?, only);
                if jobs.is_empty() {
                    bail!("现在没有要跑的");
                }
                if n > 0 {
                    what = format!("{what} {n} 条");
                }
                (n, jobs)
            }
        };
        let tracker = match pick.only {
            // 每次挑出来的不一样，不和上次比
            Some(_) => Tracker::expecting(app.root(), &project.id, UNIT_PICK, expected as u64),
            None => Tracker::start(app.root(), &project.id, UNIT_PICK, &key(&pick.suite, &pick.module, &pick.group, &pick.name)),
        };
        for (suite, jobs) in jobs {
            let ran = execute(&root, &project.id, UNIT_PICK, &manifest, &suite, &jobs, &|l| tracker.line(l)).await?;
            done.push((suite, jobs, ran));
        }
        if pick.only.is_none() && done.iter().all(|(_, _, ran)| ran.not_run.is_empty()) {
            tracker.finished()?;
        }
        Ok(())
    }
    .await;
    if !done.is_empty() {
        let mut results = read_results(app, project, &pick.workspace);
        for (suite, jobs, ran) in &done {
            record(&mut results, suite, jobs, ran);
        }
        write_results(app, project, &pick.workspace, &results)?;
    }
    let count = |r: &str| done.iter().flat_map(|(_, _, ran)| &ran.seen).filter(|(_, _, _, s)| s.result == r).count();
    let mut parts = vec![format!("通过 {}", count(PASSED) + count(FLAKY)), format!("失败 {}", count(FAILED))];
    for (label, n) in [("跳过", count(SKIPPED)), ("其中重跑后才通过", count(FLAKY))] {
        if n > 0 {
            parts.push(format!("{label} {n}"));
        }
    }
    let parts = parts.join("，");
    let some = done.iter().any(|(_, _, ran)| !ran.seen.is_empty());
    let join = |f: fn(&Ran) -> &String, by: &str| done.iter().map(|(_, _, ran)| f(ran).as_str()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(by);
    let (not_run, detail) = (join(|r| &r.not_run, "；"), join(|r| &r.detail, "\n"));
    let (ok, summary, detail) = match &outcome {
        Err(e) if some => (false, format!("{what} 没跑完：{e:#}。已经跑到的：{parts}"), detail),
        Err(e) => (false, format!("{what} 没跑成：{e:#}"), detail),
        // 挑出来的可能分好几处，有的没跑成，别的结果也要说
        Ok(()) if !not_run.is_empty() && some && pick.only.is_some() => (false, format!("{what}：{not_run}。已经跑到的：{parts}"), detail),
        Ok(()) if !not_run.is_empty() => (false, format!("{what}：{not_run}"), detail),
        // 命令正常结束也不能算通过
        Ok(()) if !some => (false, format!("{what}：一条都没跑到"), detail),
        Ok(()) => (count(FAILED) == 0, format!("{what}：{parts}"), if count(FAILED) > 0 { detail } else { String::new() }),
    };
    app.append_event(RAN, Some(&project.id), json!({"pick": pick, "ok": ok, "summary": summary, "detail": detail}))?;
    observer.changed();
    outcome
}

/// 整个文件或模块跑过的整份换掉；指名的只改那几条，其中已经不在了的（改名、删掉）去掉。
fn record(results: &mut Results, suite: &str, jobs: &[Job], ran: &Ran) {
    for job in jobs {
        let seen: Vec<_> = ran.seen.iter().filter(|(m, _, _, _)| *m == job.module).cloned().collect();
        let named = |g: &str| job.groups.iter().find(|(x, _)| x == g).map_or(&[][..], |(_, names)| names);
        let (some, whole): (Vec<_>, Vec<_>) = seen.into_iter().partition(|(_, g, _, _)| !ran.not_run.is_empty() || !named(g).is_empty());
        replace(results, suite, &job.module, &whole);
        if ran.not_run.is_empty() {
            for (group, names) in job.groups.iter().filter(|(g, _)| some.iter().any(|(_, x, _, _)| x == g)) {
                for name in names {
                    results.remove(&key(suite, &job.module, group, name));
                }
            }
        }
        for (module, group, name, one) in some {
            results.insert(key(suite, &module, &group, &name), one);
        }
    }
}

// ---- 起草和启用 ----

/// 让架构师和测试各自独立读现有的脚本，各写一份测试清单，由系统逐项比对；不一致的由架构师对照脚本说明，再给你确认。
/// 都只看不改；起草没成只记原因、返回 Ok。
pub async fn draft<A: Approver>(app: &mut AppData, project: &Project, comment: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let (worktree, _) = prepare_worktree(app.root(), &project.path, REVIEW).await?;
    let base = git(&project.path, &["rev-parse", "HEAD"]).await?;
    crate::gates::reset(&worktree, &base).await?;
    let mut desk = Desk { app, project, worktree: &worktree, base: &base, approver, observer };
    let instruction = brief(desk.app, project, comment, true)?;
    let (mut found, _) = match desk.ask(Role::Architect, &instruction).await? {
        Ok(made) => made,
        Err(error) => {
            app.append_event(DRAFT_FAILED, Some(&project.id), json!({"error": error}))?;
            observer.changed();
            return Ok(());
        }
    };
    // 不告诉测试已经有一份：看了答案再找错，容易跟着认同
    let instruction = brief(desk.app, project, comment, false)?;
    let second = desk.ask(Role::Tester, &instruction).await?;
    let (mut left, mut explained, mut missing) = (Vec::new(), String::new(), String::new());
    match second {
        Err(why) => missing = why,
        Ok((other, _)) => {
            const NAMES: (&str, &str) = ("架构师", "测试");
            left = compare::differences(&found, &other, NAMES);
            if !left.is_empty() {
                let instruction = format!(
                    "你整理过一份测试清单，另有一份是别人没看过你的、独立整理的。系统逐项比对，有这些不同：\n- {}\n\n\
                     （“架构师”是你的，“测试”是另一份。）你的清单：\n```json\n{}\n```\n另一份：\n```json\n{}\n```\n\n\
                     不要默认自己是对的，也不要为了一致就照抄：逐条回到脚本原文核对，写明脚本里哪一行说明了谁对。然后回复改好的完整清单（```json 代码块），\
                     代码块前面逐条写一行结论：采用哪边、依据是什么。只看不改任何文件，不要运行测试。\n\n{}",
                    left.join("\n- "),
                    serde_json::to_string_pretty(&found)?,
                    serde_json::to_string_pretty(&other)?,
                    fields()
                );
                match desk.ask(Role::Architect, &instruction).await? {
                    Ok((settled, reply)) => {
                        found = settled;
                        explained = reply;
                        left = compare::differences(&found, &other, NAMES);
                    }
                    Err(why) => explained = format!("架构师没能核对这些不同：{why}"),
                }
            }
        }
    }
    app.append_event(DRAFTED, Some(&project.id), json!({"manifest": found, "error": "", "compared": {"left": left, "explained": explained, "missing": missing}}))?;
    observer.changed();
    Ok(())
}

/// 起草时反复用到的东西。
struct Desk<'a, A: Approver> {
    app: &'a mut AppData,
    project: &'a Project,
    worktree: &'a Path,
    base: &'a str,
    approver: &'a A,
    observer: &'a dyn Observer,
}

impl<A: Approver> Desk<'_, A> {
    /// 让一个角色交一份清单，格式不对退回去改。返回（清单，代码块以外的说明）；交不出来是原因。
    async fn ask(&mut self, role: Role, instruction: &str) -> Result<std::result::Result<(Manifest, String), String>> {
        let mut instruction = instruction.to_string();
        let mut problems = Vec::new();
        for _ in 0..DRAFT_ATTEMPTS {
            let request = Request { project: self.project, target: REVIEW, role, instruction: &instruction, mode: Mode::ReadOnly, purpose: "unit_draft" };
            self.observer.changed();
            let observer = self.observer;
            let outcome = session::run(self.app, &request, self.approver, &|event| observer.event(role, event)).await;
            crate::gates::reset(self.worktree, self.base).await?;
            let text = match outcome {
                // 你点了停止：整件事都停下
                Err(e) if e.to_string() == session::STOPPED => return Err(e),
                Err(e) => return Ok(Err(format!("{e:#}"))),
                Ok(out) if out.result.is_error => return Ok(Err(format!("{}的会话以错误结束：{}", role.name(), out.result.error_reason()))),
                Ok(out) => out.result.text,
            };
            problems = match block(&text).map(serde_json::from_str::<Manifest>) {
                None => vec!["回复里没有 ```json 代码块".into()],
                Some(Err(e)) => vec![format!("JSON 读不出来：{e}")],
                Some(Ok(found)) => {
                    let wrong = manifest::problems(&found, self.worktree);
                    if wrong.is_empty() {
                        let said = text[..text.rfind("```json").unwrap_or(0)].trim().to_string();
                        return Ok(Ok((found, said)));
                    }
                    wrong
                }
            };
            // 每次都是新会话，看不到上一次写的，所以把要求和上次的内容都带上
            instruction = format!("{instruction}\n\n你上次的回复有问题：\n- {}\n上次写的：\n{text}\n\n请改好后重新回复完整的 ```json 代码块。", problems.join("\n- "));
        }
        Ok(Err(format!("{}写了 {DRAFT_ATTEMPTS} 次清单仍不合格：\n- {}", role.name(), problems.join("\n- "))))
    }
}

/// 最后一个 ```json 代码块。
fn block(text: &str) -> Option<&str> {
    let start = text.rfind("```json")? + "```json".len();
    text[start..].split("```").next().map(str::trim)
}

/// `history`：带上上一份清单没通过的原因（只给架构师）。
fn brief(app: &AppData, project: &Project, comment: &str, history: bool) -> Result<String> {
    let command = crate::implement::unit_command(&project.path).ok().flatten().unwrap_or_default();
    let known = if command.is_empty() { "项目还没有接入单元测试命令，从构建文件里看用了什么测试框架。".to_string() } else { format!("现在整套单元测试的命令是 `{command}`，读它和它调用的脚本。") };
    let before = events_of(app, project)?.into_iter().rev().find(|e| e.kind == REFUSED || e.kind == ENABLED).filter(|e| history && e.kind == REFUSED);
    let before = before.map(|e| format!("\n\n上一份清单验证没通过，原因：\n{}", e.data["error"].as_str().unwrap_or_default())).unwrap_or_default();
    let comment = if comment.trim().is_empty() { String::new() } else { format!("\n\n提出人的意见：{comment}") };
    Ok(format!(
        "以后单元测试由系统直接调用测试框架来跑（能单独跑一条），不再经过项目的脚本。请把现有脚本里的约定整理成一份测试清单。只看不改任何文件，不要运行测试。{known}\n\n\
         回复最后用一个 ```json 代码块写清单。{}\n\n\
         脚本里每一步都要有着落：要么在 suites，要么在 checks，要么在 env 或 prepare。写完从头到尾对照一遍脚本，漏一套测试或一步检查，以后就没人跑它了。拿不准的在代码块前面说明。{before}{comment}",
        fields()
    ))
}

/// 清单各字段怎么写。
fn fields() -> String {
    format!(
        "字段如下（没有的整项不写，不要加别的字段）：\n\
         - from：{{\"script\": 整理自哪个脚本的路径}}。\n\
         - env：跑测试前要设的环境变量，每项 name、command（现取它的命令，结果就是变量的值）、secret（密码、密钥写 true）。不要把密码本身写进来。\n\
         - suites：每种测试框架、每个目录写一套：\n\
         · name：给人看的短名字，如“后端”。dir：在哪个目录运行，根目录写 \".\"。\n\
         · framework：{built} 有内置支持，直接写名字；{later} 也写名字（系统之后支持）；别的框架不写这一项，改写 list、one、group、results。\n\
         · program：启动框架的程序，和默认的（mvn、cargo、go、python3 -m pytest、项目装的 vitest）不同才写，数组，如 [\"uv\", \"run\", \"pytest\"]。args：每次都要带的参数（如 maven 的 \"-o\"、cargo 的 \"--all-features\"）。prepare：运行前要做的命令（装依赖）。\n\
         · exclude：脚本里跳过的测试。maven 写“类”或“类#测试”；go 写“包#测试”，pytest 写“文件#测试”，vitest 写“文件#外层 > 测试”，cargo 写“lib#测试”或“test:目标#测试”。retry：失败可以重跑的类（或包、文件）和次数，如 {{\"类\": 2}}。这两项只能写 quality-gates.json 的 skips 里登记过的。\n\
         · only_when_changed：只在改到这些路径时才跑的，写路径通配。\n\
         · 没有内置支持的框架：list 写 command（数组，程序和参数各一项）和 pattern（Python 正则，用 (?P<group>…) 认文件或类、(?P<name>…) 认测试名，按行匹配列出测试的输出）；\
         one（跑一条）和 group（跑一个文件）是命令数组，用 {{group}}、{{name}} 占位，框架按正则匹配名字的用 {{name_re}}；能出 JUnit XML 报告的用 {{report}} 指出写到哪，不能出的写 results：pattern（多一个 (?P<result>…)）、passed（哪些字样算通过）、skipped。\n\
         - checks：脚本里不是单元测试的检查（守卫自测等），每项 name、command。",
        built = manifest::BUILT_IN.join("、"),
        later = manifest::LATER.join("、"),
    )
}

/// 搭骨架时给架构师的要求：测试框架是他定的，清单顺手写好，合并后测试页直接能用。
pub fn scaffold_rule() -> String {
    format!("还要在仓库根目录写 {}（JSON）：系统按它列出单元测试、单独跑一条。{}", manifest::FILE, fields())
}

/// 骨架里写的清单能不能用：没写、写得不对或验证不过，返回原因。通过时记下脚本的版本并提交。
pub(crate) async fn settle_in(app: &AppData, project: &Project, thread: &str, worktree: &Path, observer: &dyn Observer) -> Result<Option<String>> {
    let mut found = match manifest::load(worktree) {
        Ok(Some(m)) => m,
        Ok(None) => return Ok(Some(format!("没有写 {}", manifest::FILE))),
        Err(e) => return Ok(Some(format!("{e:#}"))),
    };
    let problems = manifest::problems(&found, worktree);
    if !problems.is_empty() {
        return Ok(Some(problems.join("\n- ")));
    }
    let _turn = turn::wait(app.root(), &project.id, thread, Queue::Tests, observer).await?;
    for suite in found.suites.iter().filter(|s| s.supported()) {
        match verify(worktree, &project.id, thread, &found, suite).await {
            Err(e) if e.to_string() == session::STOPPED => return Err(e),
            Err(e) => return Ok(Some(format!("“{}”验证没通过：{e:#}", suite.name))),
            Ok(()) => {}
        }
    }
    if let Some(from) = &mut found.from {
        from.version = git(worktree, &["hash-object", "--", &from.script]).await.unwrap_or_default();
    }
    let path = worktree.join(manifest::FILE);
    std::fs::write(&path, serde_json::to_string_pretty(&found)? + "\n")?;
    flow::commit_file(worktree, &path, "测试清单验证通过").await?;
    Ok(None)
}

/// 你确认了清单：先验证它真的能用，再写进项目并提交。验证没过就不写，记下原因。
pub async fn enable(app: &mut AppData, project: &Project, observer: &dyn Observer) -> Result<()> {
    let result = async {
        let mut found = view(app, project).await?.draft.context("没有等你确认的测试清单")?;
        let problems = manifest::problems(&found, &project.path);
        if !problems.is_empty() {
            bail!("清单和现在的代码对不上了，请让架构师重新整理：\n- {}", problems.join("\n- "));
        }
        let _turn = turn::wait(app.root(), &project.id, UNIT_PICK, Queue::Tests, observer).await?;
        for suite in found.suites.iter().filter(|s| s.supported()) {
            verify(&project.path, &project.id, UNIT_PICK, &found, suite).await.with_context(|| format!("“{}”验证没通过", suite.name))?;
        }
        if let Some(from) = &mut found.from {
            from.version = script_version(project, &from.script).await;
        }
        let path = project.path.join(manifest::FILE);
        if !git(&project.path, &["status", "--porcelain", "--", manifest::FILE]).await?.is_empty() {
            bail!("项目里的 {} 有没提交的改动，先处理它", manifest::FILE);
        }
        let before = std::fs::read_to_string(&path).ok();
        std::fs::write(&path, serde_json::to_string_pretty(&found)? + "\n")?;
        if let Err(e) = flow::commit_file(&project.path, &path, "接入测试清单：单元测试由 Crewforge 驱动").await {
            // 项目自己的提交检查没过：不留半成品在主目录里（写之前确认过这个文件没有别人的改动）
            git(&project.path, &["reset", "-q", "--", manifest::FILE]).await?;
            match before {
                Some(text) => std::fs::write(&path, text)?,
                None => std::fs::remove_file(&path)?,
            }
            return Err(e.context("清单验证通过了，但提交不进去，已还原"));
        }
        app.append_event(ENABLED, Some(&project.id), json!({"manifest": found}))
    }
    .await;
    if let Err(e) = &result {
        app.append_event(REFUSED, Some(&project.id), json!({"error": format!("{e:#}")}))?;
    }
    observer.changed();
    result
}

/// 清单能不能用，跑了才算：列得出、单独跑一条认得出结果、跑不存在的不会说通过。
async fn verify(root: &Path, project_id: &str, thread: &str, manifest: &Manifest, suite: &Suite) -> Result<()> {
    let dir = root.join(&suite.dir);
    let envs = environment(root, manifest).await?.0;
    let listed = list(suite, &dir, &envs).await?;
    let depends = if suite.framework == "maven" { maven::depends(&dir, &maven::modules(&dir)) } else { BTreeMap::new() };
    // 挑依赖最少的模块里的一条，快一些
    let excluded = |l: &Listed| l.tests.first().is_none_or(|t| is_excluded(suite, &l.group, t));
    let first = listed.iter().filter(|l| !l.tests.is_empty() && !excluded(l)).min_by_key(|l| depends.get(&l.module).map_or(0, |d| d.len())).context("一个测试都没列出来")?;
    let pick = Pick { suite: suite.name.clone(), module: first.module.clone(), group: first.group.clone(), name: first.tests[0].clone(), ..Default::default() };
    let ran = execute(root, project_id, thread, manifest, &suite.name, &[Job::of(&pick)], &|_| {}).await?;
    if ran.seen.is_empty() {
        bail!("单独跑 {} 时认不出结果。{}\n{}", described(&pick), ran.not_run, ran.detail);
    }
    let ghost = Pick { name: "crewforgeNoSuchTest".into(), ..pick };
    let ran = execute(root, project_id, thread, manifest, &suite.name, &[Job::of(&ghost)], &|_| {}).await?;
    // 有的框架把“找不到这条”报成失败，那是对的；报成通过或跳过才说明认结果的办法不对
    if ran.seen.iter().any(|(_, _, _, s)| s.result != FAILED) {
        bail!("跑一条不存在的测试，结果却不是没跑到，说明认结果的办法不对");
    }
    Ok(())
}
