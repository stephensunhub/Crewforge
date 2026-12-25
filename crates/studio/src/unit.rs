//! 单元测试由 Crewforge 直接驱动：列出有哪些测试，单独跑一条、一个文件、一个模块，逐条记结果。
//!
//! 每种框架只要回答：怎么列、怎么跑一条、结果在哪看。常用的有内置配方（[`maven`]），别的写在测试清单里，不用改这里。
//! 见 docs/design-test-runner.md。合并前的检查还没有改用它（第 3 步）。

mod compare;
pub mod manifest;
mod maven;
mod report;

use crate::flow::{self, Observer};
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

fn results_path(app: &AppData, project: &Project) -> PathBuf {
    app.root().join("unit").join(format!("{}.json", project.id))
}

fn read_results(app: &AppData, project: &Project) -> Results {
    // 坏了或没有就当没跑过，重跑就有
    std::fs::read_to_string(results_path(app, project)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn write_results(app: &AppData, project: &Project, results: &Results) -> Result<()> {
    let path = results_path(app, project);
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
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupView {
    pub group: String,
    pub tests: Vec<TestView>,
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
    /// 列不出来的原因
    pub error: String,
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
    let events = events_of(app, project)?;
    let text = |e: &Event, k: &str| e.data[k].as_str().unwrap_or_default().to_string();
    let mut view = View { wired: crate::implement::unit_command(&project.path).ok().flatten().is_some(), ..Default::default() };
    // 起草之后还没启用的才要确认；启用没成的，草稿还在，附上原因
    let step = events.iter().rev().find(|e| [DRAFTED, DRAFT_FAILED, ENABLED, REFUSED].contains(&e.kind.as_str()));
    if let Some(e) = step.filter(|e| e.kind != ENABLED) {
        view.error = text(e, "error");
        let drafted = events.iter().rev().take_while(|e| e.kind != ENABLED).find(|e| e.kind == DRAFTED);
        view.draft = drafted.and_then(|e| serde_json::from_value(e.data["manifest"].clone()).ok());
        view.compared = drafted.and_then(|e| serde_json::from_value(e.data["compared"].clone()).ok());
    }
    view.last = events.iter().rev().find(|e| e.kind == RAN).map(|e| Last { at: e.at, ok: e.data["ok"] == true, summary: text(e, "summary"), detail: text(e, "detail") });
    let manifest = match manifest::load(&project.path) {
        Ok(Some(m)) => m,
        Ok(None) => return Ok(view),
        Err(e) => {
            view.error = format!("{e:#}");
            return Ok(view);
        }
    };
    view.ready = true;
    if let Some(from) = &manifest.from {
        if script_version(project, &from.script).await != from.version {
            view.script_changed = from.script.clone();
        }
    }
    let results = read_results(app, project);
    for suite in &manifest.suites {
        view.suites.push(suite_view(project, suite, &results).await);
    }
    Ok(view)
}

async fn script_version(project: &Project, script: &str) -> String {
    git(&project.path, &["hash-object", "--", script]).await.unwrap_or_default()
}

async fn suite_view(project: &Project, suite: &Suite, results: &Results) -> SuiteView {
    let mut view = SuiteView { name: suite.name.clone(), framework: suite.framework.clone(), supported: suite.supported(), modules: Vec::new(), error: String::new() };
    if !view.supported {
        return view;
    }
    let dir = project.path.join(&suite.dir);
    let listed = match cached(suite, &dir).await {
        Ok(l) => l,
        Err(e) => {
            view.error = format!("{e:#}");
            Vec::new()
        }
    };
    let changed = last_changes(suite, &dir, &listed).await;
    let mut modules: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();
    for l in listed {
        modules.entry(l.module).or_default().insert(l.group, l.tests);
    }
    // 继承来的测试源码里看不出，跑过才知道
    for k in results.keys() {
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
        let groups = groups
            .into_iter()
            .map(|(group, tests)| {
                let class = manifest::class_of(&group).to_string();
                let tests = tests
                    .into_iter()
                    .map(|name| {
                        let saved = results.get(&key(&suite.name, &module, &group, &name)).cloned().unwrap_or_default();
                        let excluded = suite.exclude.iter().any(|e| manifest::class_of(e) == class && e.split_once('#').is_none_or(|(_, n)| n == name));
                        TestView { stale: saved.at > 0 && saved.at < since, result: saved.result, at: saved.at, ms: saved.ms, message: saved.message, excluded, name }
                    })
                    .collect();
                GroupView { group, tests }
            })
            .collect();
        view.modules.push(ModuleView { module, groups });
    }
    view
}

/// 每个模块（连同它用到的模块）的文件最近一次改动的时间。
async fn last_changes(suite: &Suite, dir: &Path, listed: &[Listed]) -> HashMap<String, i64> {
    let modules: Vec<String> = listed.iter().map(|l| l.module.clone()).collect::<BTreeSet<_>>().into_iter().collect();
    let files = git(dir, &["ls-files", "--cached", "--others", "--exclude-standard"]).await.unwrap_or_default();
    let stamps: Vec<(&str, i64)> = files.lines().filter_map(|f| Some((f, millis(dir.join(f).metadata().ok()?.modified().ok()?)))).collect();
    let newest = |m: &str| stamps.iter().filter(|(f, _)| m.is_empty() || f.strip_prefix(m).is_some_and(|r| r.starts_with('/'))).map(|(_, t)| *t).max().unwrap_or(0);
    let own: HashMap<&String, i64> = modules.iter().map(|m| (m, newest(m))).collect();
    let depends = if suite.framework == "maven" { maven::depends(dir, &maven::modules(dir)) } else { BTreeMap::new() };
    modules.iter().map(|m| (m.clone(), depends.get(m).into_iter().flatten().chain([m]).map(|d| own.get(d).copied().unwrap_or_else(|| newest(d))).max().unwrap_or(0))).collect()
}

/// 自己写配方的要运行命令才列得出；页面刷新很勤，文件没变就用上次列出来的。
async fn cached(suite: &Suite, dir: &Path) -> Result<Vec<Listed>> {
    type Known = HashMap<(PathBuf, String), (i64, Vec<Listed>)>;
    static KNOWN: std::sync::LazyLock<std::sync::Mutex<Known>> = std::sync::LazyLock::new(Default::default);
    if suite.framework == "maven" {
        return list(suite, dir).await;
    }
    let files = git(dir, &["ls-files", "--cached", "--others", "--exclude-standard"]).await.unwrap_or_default();
    let stamp = files.lines().filter_map(|f| Some(millis(dir.join(f).metadata().ok()?.modified().ok()?))).max().unwrap_or(0) + files.lines().count() as i64;
    let at = (dir.to_path_buf(), format!("{:?}", suite.list));
    if let Some((s, listed)) = KNOWN.lock().unwrap().get(&at) {
        if *s == stamp {
            return Ok(listed.clone());
        }
    }
    let listed = list(suite, dir).await?;
    KNOWN.lock().unwrap().insert(at, (stamp, listed.clone()));
    Ok(listed)
}

async fn list(suite: &Suite, dir: &Path) -> Result<Vec<Listed>> {
    if suite.framework == "maven" {
        return Ok(maven::list(dir));
    }
    let listing = suite.list.as_ref().context("清单里没有写怎么列出测试")?;
    let out = crewforge_engine::command::run_args(dir, &listing.command, &[], Duration::from_secs(120)).await?;
    let rule = manifest::Reading { pattern: listing.pattern.clone(), ..Default::default() };
    let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for t in report::text(&rule, &out.text).await? {
        groups.entry(t.group).or_default().push(t.name);
    }
    if groups.is_empty() {
        bail!("一个测试都没列出来（退出码 {}）。输出末尾：\n{}", out.code.map_or("无".into(), |c| c.to_string()), crate::implement::tail(&out.text));
    }
    Ok(groups.into_iter().map(|(group, tests)| Listed { module: String::new(), group, tests }).collect())
}

// ---- 跑 ----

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

async fn execute(root: &Path, project_id: &str, thread: &str, manifest: &Manifest, pick: &Pick) -> Result<Ran> {
    let suite = manifest.suites.iter().find(|s| s.name == pick.suite).with_context(|| format!("测试清单里没有“{}”", pick.suite))?;
    if !suite.supported() {
        bail!("“{}”现在还不能逐条跑", suite.name);
    }
    let dir = root.join(&suite.dir);
    let (_stoppable, signal) = session::Stoppable::register(project_id, thread);
    let work = async {
        let (envs, hidden) = environment(root, manifest).await?;
        for command in &suite.prepare {
            let out = crewforge_engine::command::run(&dir, command, LIMIT).await?;
            if out.code != Some(0) {
                bail!("准备步骤没成（{command}）：\n{}", mask(&crate::implement::tail(&out.text), &hidden));
            }
        }
        if suite.framework == "maven" { run_maven(suite, &dir, pick, &envs, &hidden).await } else { run_declared(suite, &dir, pick, &envs, &hidden).await }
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

async fn run_maven(suite: &Suite, dir: &Path, pick: &Pick, envs: &[(String, String)], hidden: &[String]) -> Result<Ran> {
    let listed = maven::list(dir);
    let batches = maven::batches(suite, dir, &listed, pick);
    if batches.is_empty() {
        bail!("没有找到要跑的测试：{}", described(pick));
    }
    let mut ran = Ran { seen: Vec::new(), not_run: String::new(), detail: String::new() };
    for batch in batches {
        let reports = maven::reports(dir, &pick.module);
        let before = report::existing(&reports);
        let out = crewforge_engine::command::run_args(dir, &batch.argv, envs, LIMIT).await?;
        let seen = report::junit(&reports, &before).await?;
        let mut any = false;
        for t in seen {
            let name = report::base(&t.name).to_string();
            // 指名跑一条时，报告里只该有它；别的不是这次要的
            if !pick.name.is_empty() && name != pick.name {
                continue;
            }
            any = true;
            combine(&mut ran.seen, t.group.clone(), pick.module.clone(), name, saved(&t, hidden), &t.name);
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

async fn run_declared(suite: &Suite, dir: &Path, pick: &Pick, envs: &[(String, String)], hidden: &[String]) -> Result<Ran> {
    let template = if pick.name.is_empty() { &suite.group } else { &suite.one };
    if template.is_empty() || (pick.group.is_empty() && pick.name.is_empty()) {
        bail!("“{}”的清单里没有写怎么跑 {}", suite.name, described(pick));
    }
    let file = std::env::temp_dir().join(format!("crewforge-{}.xml", uuid::Uuid::new_v4()));
    // 每项各自替换，名字里有空格、引号也只是一个参数
    let argv: Vec<String> = template.iter().map(|a| a.replace("{group}", &pick.group).replace("{name}", &pick.name).replace("{report}", &file.to_string_lossy())).chain(suite.args.iter().cloned()).collect();
    let out = crewforge_engine::command::run_args(dir, &argv, envs, LIMIT).await?;
    let seen = match &suite.results {
        Some(reading) => report::text(reading, &out.text).await,
        None => report::junit(&file, &Default::default()).await,
    };
    let _ = std::fs::remove_file(&file);
    let mut ran = Ran { seen: Vec::new(), not_run: String::new(), detail: String::new() };
    for t in seen? {
        if !pick.name.is_empty() && t.name != pick.name {
            continue;
        }
        // 报告里的类名写法各框架不同（tests/a.py 对 tests.a），指定了文件就按指定的记
        let group = if pick.group.is_empty() { t.group.clone() } else { pick.group.clone() };
        combine(&mut ran.seen, group, String::new(), t.name.clone(), saved(&t, hidden), &t.name);
    }
    if out.code != Some(0) {
        ran.detail = mask(&crate::implement::failures(&out.text), hidden);
        if ran.seen.is_empty() {
            ran.not_run = "没跑起来".into();
        }
    }
    Ok(ran)
}

fn described(pick: &Pick) -> String {
    let class = manifest::class_of(&pick.group);
    match (pick.group.is_empty(), pick.name.is_empty()) {
        (_, false) => format!("{class}#{}", pick.name),
        (false, true) => class.to_string(),
        _ if pick.module.is_empty() => pick.suite.clone(),
        _ => pick.module.clone(),
    }
}

/// 跑一条、一个文件或一个模块，记下结果。测试没过不算出错；没跑成时原因记进事件，再交给调用方。
pub async fn run(app: &mut AppData, project: &Project, pick: &Pick, observer: &dyn Observer) -> Result<()> {
    let outcome = async {
        let manifest = manifest::load(&project.path)?.context("项目还没有测试清单，先让架构师整理")?;
        let _turn = turn::wait(app.root(), &project.id, UNIT_PICK, Queue::Tests, observer).await?;
        execute(&project.path, &project.id, UNIT_PICK, &manifest, pick).await
    }
    .await;
    let what = described(pick);
    let (ok, summary, detail) = match &outcome {
        Err(e) => (false, format!("{what} 没跑成：{e:#}"), String::new()),
        Ok(ran) => {
            let mut results = read_results(app, project);
            // 整个文件或模块重跑过：以前有、现在不在了的（改名、删掉）去掉
            if pick.name.is_empty() && ran.not_run.is_empty() {
                let done: BTreeSet<&String> = ran.seen.iter().map(|(_, g, _, _)| g).collect();
                results.retain(|k, _| {
                    let p: Vec<&str> = k.split('\u{1f}').collect();
                    !(p.len() == 4 && p[0] == pick.suite && p[1] == pick.module && done.iter().any(|g| g.as_str() == p[2]))
                });
            }
            for (module, group, name, one) in &ran.seen {
                results.insert(key(&pick.suite, module, group, name), one.clone());
            }
            write_results(app, project, &results)?;
            let count = |r: &str| ran.seen.iter().filter(|(_, _, _, s)| s.result == r).count();
            let mut parts = vec![format!("通过 {}", count(PASSED) + count(FLAKY)), format!("失败 {}", count(FAILED))];
            for (label, n) in [("跳过", count(SKIPPED)), ("其中重跑后才通过", count(FLAKY))] {
                if n > 0 {
                    parts.push(format!("{label} {n}"));
                }
            }
            if !ran.not_run.is_empty() {
                (false, format!("{what}：{}", ran.not_run), ran.detail.clone())
            } else if ran.seen.is_empty() {
                // 命令正常结束也不能算通过
                (false, format!("{what}：一条都没跑到"), ran.detail.clone())
            } else {
                (count(FAILED) == 0, format!("{what}：{}", parts.join("，")), if count(FAILED) > 0 { ran.detail.clone() } else { String::new() })
            }
        }
    };
    app.append_event(RAN, Some(&project.id), json!({"pick": pick, "ok": ok, "summary": summary, "detail": detail}))?;
    observer.changed();
    outcome.map(|_| ())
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
         · args：每次都要带的参数（如 maven 的 \"-o\"）。prepare：运行前要做的命令（装依赖）。\n\
         · exclude：脚本里跳过的测试，写“类”或“类#测试”。retry：失败可以重跑的类和次数，如 {{\"类\": 2}}。这两项只能写 quality-gates.json 的 skips 里登记过的。\n\
         · only_when_changed：只在改到这些路径时才跑的，写路径通配。\n\
         · 没有内置支持的框架：list 写 command（数组，程序和参数各一项）和 pattern（Python 正则，用 (?P<group>…) 认文件或类、(?P<name>…) 认测试名，按行匹配列出测试的输出）；\
         one（跑一条）和 group（跑一个文件）是命令数组，用 {{group}}、{{name}} 占位；能出 JUnit XML 报告的用 {{report}} 指出写到哪，不能出的写 results：pattern（多一个 (?P<result>…)）、passed（哪些字样算通过）、skipped。\n\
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
    let listed = list(suite, &dir).await?;
    let depends = if suite.framework == "maven" { maven::depends(&dir, &maven::modules(&dir)) } else { BTreeMap::new() };
    // 挑依赖最少的模块里的一条，快一些
    let excluded = |l: &Listed| suite.exclude.iter().any(|e| manifest::class_of(e) == manifest::class_of(&l.group));
    let first = listed.iter().filter(|l| !l.tests.is_empty() && !excluded(l)).min_by_key(|l| depends.get(&l.module).map_or(0, |d| d.len())).context("一个测试都没列出来")?;
    let pick = Pick { suite: suite.name.clone(), module: first.module.clone(), group: first.group.clone(), name: first.tests[0].clone() };
    let ran = execute(root, project_id, thread, manifest, &pick).await?;
    if ran.seen.is_empty() {
        bail!("单独跑 {} 时认不出结果。{}\n{}", described(&pick), ran.not_run, ran.detail);
    }
    let ghost = Pick { name: "crewforgeNoSuchTest".into(), ..pick };
    let ran = execute(root, project_id, thread, manifest, &ghost).await?;
    if !ran.seen.is_empty() {
        bail!("跑一条不存在的测试也报出了结果，说明认结果的办法不对");
    }
    Ok(())
}
