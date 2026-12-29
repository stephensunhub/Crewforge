//! 用例视图：整个项目的用例，按业务功能（`docs/用例/<业务功能>.md`）分组，也可按需求看；每条带最近一次测试的结果、挂在它下面的 bug。
//! 读的是项目主目录（主分支）；还没批准的用例在对应需求里看。
//!
//! 两种测试（见 docs/决策记录/集成测试只由AI驱动.md）：
//! - 单元测试：程序跑单元门禁的命令，结果记 `all_case_results`（带运行范围），和需求里“运行测试”的结果分开记。
//!   测试命令是项目自己写的一整条，跑一条也是跑一遍全部，只记这一条的结果。
//! - 集成测试：AI 驱动（`ai_test`），结果记 `ai_case_results`，判断失败的提 bug。

use crate::flow::Observer;
use crate::implement;
use crate::session::UNIT_TEST;
use anyhow::{Result, bail};
use crewforge_store::app::{AppData, Event, Project};
use crewforge_store::repo::{Case, CaseKind, Repo, Verify};
use serde::Serialize;
use serde_json::json;
use std::path::Path;

pub const EVENT: &str = "all_case_results";

/// 测哪些用例。
#[derive(Debug, Clone, PartialEq)]
pub enum Scope {
    All,
    Requirement(String),
    Case(String),
}

impl Scope {
    pub fn includes(&self, case: &crewforge_store::repo::Case) -> bool {
        match self {
            Scope::All => true,
            Scope::Requirement(id) => case.requirements.contains(id),
            Scope::Case(id) => &case.id == id,
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Scope::All => json!({"kind": "all"}),
            Scope::Requirement(id) => json!({"kind": "requirement", "id": id}),
            Scope::Case(id) => json!({"kind": "case", "id": id}),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct View {
    pub groups: Vec<Group>,
    /// 用例里出现过的需求（编号、名称），按编号排；名称找不到时是空
    pub requirements: Vec<RequirementRef>,
    /// 用例格式写坏时的原因；这时 groups 是空的
    pub error: String,
    /// 最近一次单元测试的概况；没跑过是 None
    pub unit_last: Option<LastRun>,
    /// 最近一次集成测试（AI）的概况；没测过是 None
    pub ai_last: Option<LastRun>,
    /// 正在测第几批；没在测是空
    pub ai_batch: String,
    /// 集成测试清单
    pub integration: crate::integration::View,
    /// 单元门禁运行的命令；没接入是空。没有用例时靠它说明项目其实有测试
    pub unit_command: String,
    /// 导入的项目里还没迁过来的用例文档；新项目总是空的
    pub legacy: Vec<crate::legacy_cases::Legacy>,
}

/// 最近一次测试的概况。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LastRun {
    pub at: i64,
    /// 跑成了而且没有失败的
    pub ok: bool,
    /// “通过 30，失败 4”，或“没跑起来…”“没测成…”
    pub summary: String,
    /// 花了多少（美元，AI 测试才有）
    pub cost_usd: Option<f64>,
    /// 单元测试没通过时，哪里失败的输出；通过是空
    pub detail: String,
}

/// 单元测试对一条用例最近一次的结果。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct LayerResult {
    /// 通过 | 失败 | 没有结果；还没跑过是空
    pub result: String,
    /// 那次的时间（Unix 毫秒），没跑过是 0
    pub at: i64,
}

/// 一个业务功能：一个用例文件。
#[derive(Debug, Clone, Serialize)]
pub struct Group {
    /// 业务功能名（文件名去掉 .md）
    pub name: String,
    pub path: String,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Item {
    pub id: String,
    pub title: String,
    /// 集成 | 单元
    pub kind: String,
    /// 自动 | 人工
    pub verify: String,
    pub requirements: Vec<String>,
    pub body: String,
    /// 集成用例在哪些端测；没有清单或没写是空
    pub surfaces: Vec<String>,
    /// 按声明的类型看的结论：单元用例看单元测试（通过 | 失败 | 没有结果），集成用例看 AI（通过 | 失败 | 判断不了）；没测过是空
    pub result: String,
    pub unit: LayerResult,
    /// 最近一次集成测试（AI）的判断
    pub ai: crate::ai_test::Verdict,
    pub bugs: Vec<BugRef>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RequirementRef {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BugRef {
    pub id: String,
    pub name: String,
    pub status: String,
}

pub fn view(app: &AppData, project: &Project) -> Result<View> {
    view_on(app, project, "")
}

/// 集成测试的结果看哪个环境的；空是本机。单元测试和环境无关。
pub fn view_on(app: &AppData, project: &Project, env: &str) -> Result<View> {
    let repo = Repo::open(&project.path)?;
    let events = app.events()?.events;
    let mine = |kind: &str| -> Vec<Event> { events.iter().filter(|e| e.kind == kind && e.project_id.as_deref() == Some(project.id.as_str())).cloned().collect() };
    // 没有层的旧记录（两层混着跑的）、集成层的旧记录不用
    let runs: Vec<Event> = mine(EVENT).into_iter().filter(|e| e.data["layer"] == "unit").collect();
    let ai_runs = crate::ai_test::on(mine(crate::ai_test::EVENT), env);
    let judged = crate::ai_test::on(crate::ai_test::events_of(app, project)?, env);
    let ai_last = ai_summary(&ai_runs);
    let ai_batch = crate::ai_test::batch_label(&events, &project.id);
    let integration = crate::integration::view(app, project)?;
    // 门禁配置读不出来时当作没接入，具体的错误在规范页看
    let unit_command = crate::implement::unit_command(&project.path).ok().flatten().unwrap_or_default();
    // 只是建议，找不成不影响看用例
    let legacy = crate::legacy_cases::find(app, project).unwrap_or_default();
    // 用例格式写坏时别让整页打不开，原因显示在页面上
    let cases = match repo.cases() {
        Ok(all) => all,
        Err(e) => return Ok(View { groups: Vec::new(), requirements: Vec::new(), error: format!("{e:#}"), unit_last: unit_summary(&runs, &[]), ai_last, ai_batch, integration, unit_command, legacy }),
    };
    let unit_ids: Vec<String> = cases.iter().filter(|c| c.kind == CaseKind::Unit).map(|c| c.id.clone()).collect();
    let unit_last = unit_summary(&runs, &unit_ids);
    let summaries = crate::flow::list(app.root(), project).unwrap_or_default();
    let mut ids: Vec<String> = cases.iter().flat_map(|c| c.requirements.clone()).collect();
    ids.sort();
    ids.dedup();
    let requirements = ids.into_iter().map(|id| RequirementRef { name: summaries.iter().find(|s| s.id == id).map(|s| s.name.clone()).unwrap_or_default(), id }).collect();
    let bugs = repo.bugs().unwrap_or_default();
    let mut groups: Vec<Group> = Vec::new();
    let manifest = crate::integration::manifest::load(&project.path, env).ok().flatten();
    for (name, path, of) in grouped(&project.path, &cases)? {
        let items = of
            .iter()
            .map(|c| {
                let unit = last_result(&runs, &c.id);
                let ai = crate::ai_test::latest(&judged, &c.id);
                Item {
                    id: c.id.clone(),
                    title: c.title.clone(),
                    kind: if c.kind == CaseKind::Integration { "集成" } else { "单元" }.into(),
                    verify: if c.verify == Verify::Manual { "人工" } else { "自动" }.into(),
                    requirements: c.requirements.clone(),
                    body: c.body.clone(),
                    surfaces: manifest.as_ref().filter(|_| c.kind == CaseKind::Integration).map(|m| m.places(&name, &c.id, &c.surfaces)).unwrap_or_default(),
                    result: if c.kind == CaseKind::Integration { ai.result.clone() } else { unit.result.clone() },
                    unit,
                    ai,
                    bugs: bugs.iter().filter(|b| crate::bugs::mentions_case(&b.case, &c.id)).map(|b| BugRef { id: b.id.clone(), name: b.name.clone(), status: b.status.clone() }).collect(),
                }
            })
            .collect();
        groups.push(Group { name, path, items });
    }
    Ok(View { groups, requirements, error: String::new(), unit_last, ai_last, ai_batch, integration, unit_command, legacy })
}

/// 这次运行的范围（全部的不写）：“只跑了需求 001：”“只跑了 C-退款-001：”。
fn scope_label(e: &Event) -> String {
    let scope = &e.data["scope"];
    let id = scope["id"].as_str().unwrap_or_default();
    match scope["kind"].as_str() {
        Some("requirement") => format!("只跑了需求 {id}："),
        Some("case") => format!("只跑了 {id}："),
        _ => String::new(),
    }
}

/// 这条用例最近一次单元测试的结果（跑一条、跑一个需求的那次只含部分用例，所以按用例找）。
pub(crate) fn last_result(runs: &[Event], case: &str) -> LayerResult {
    runs.iter().rev().find_map(|e| e.data["results"][case].as_str().map(|r| LayerResult { result: r.to_string(), at: e.at })).unwrap_or_default()
}

/// 最近一次单元测试的概况。通过、失败只数单元用例（集成用例在单元测试里没有结果是正常的）；`units` 为空时数全部。
pub(crate) fn unit_summary(runs: &[Event], units: &[String]) -> Option<LastRun> {
    let e = runs.last()?;
    let first_line = |s: &str| s.lines().next().unwrap_or_default().to_string();
    let detail = e.data["not_run"].as_str().or(e.data["detail"].as_str()).unwrap_or_default().to_string();
    let (ok, summary) = if let Some(why) = e.data["error"].as_str() {
        (false, format!("没跑成：{}", first_line(why)))
    } else if let Some(why) = e.data["not_run"].as_str() {
        (false, first_line(why))
    } else if units.is_empty() && e.data["ok"].is_boolean() {
        // 没有带编号的单元用例：只有整套的总结果
        let ok = e.data["ok"] == true;
        let total = e.data["total"].as_u64();
        (ok, match (ok, total) {
            (true, Some(n)) => format!("全部通过，共 {n} 个测试"),
            (true, None) => "全部通过".into(),
            (false, Some(n)) => format!("没通过，停下前跑了 {n} 个测试"),
            (false, None) => "没通过".into(),
        })
    } else {
        let results: Vec<&str> = e.data["results"].as_object().map(|m| m.iter().filter(|(id, _)| units.is_empty() || units.contains(id)).filter_map(|(_, v)| v.as_str()).collect()).unwrap_or_default();
        let count = |r: &str| results.iter().filter(|x| **x == r).count();
        let (passed, failed, unknown) = (count(crate::results::PASSED), count(crate::results::FAILED), count(crate::results::UNKNOWN));
        let mut summary = format!("通过 {passed}，失败 {failed}");
        if unknown > 0 {
            summary.push_str(&format!("，没有结果 {unknown}"));
        }
        if let (Some(n), Some("all")) = (e.data["total"].as_u64(), e.data["scope"]["kind"].as_str()) {
            summary.push_str(&format!("；整套共 {n} 个测试，{}", if e.data["ok"] == true { "全部通过" } else { "没通过" }));
        }
        (failed == 0 && unknown == 0, summary)
    };
    Some(LastRun { at: e.at, ok, summary: format!("{}{summary}", scope_label(e)), cost_usd: None, detail })
}

/// 最近一次集成测试的概况。一次分几批、每批记一条，同一次的合起来算。
fn ai_summary(runs: &[Event]) -> Option<LastRun> {
    let e = runs.last()?;
    // 以前的记录没有分批，一条就是一次
    let of: Vec<&Event> = match e.data["run"].as_str() {
        Some(run) => runs.iter().filter(|x| x.data["run"] == run).collect(),
        None => vec![e],
    };
    let results: Vec<&str> = of.iter().filter_map(|e| e.data["results"].as_object()).flat_map(|m| m.values().filter_map(|v| v["result"].as_str())).collect();
    let count = |r: &str| results.iter().filter(|x| **x == r).count();
    let (passed, failed, unsure) = (count(crate::ai_test::PASSED), count(crate::ai_test::FAILED), count(crate::ai_test::UNSURE));
    if let Some(why) = crate::ai_test::told_nothing(e).filter(|_| of.len() == 1) {
        return Some(LastRun { at: e.at, ok: false, summary: format!("没测成：一条都判断不了：{why}"), cost_usd: e.data["cost_usd"].as_f64(), detail: String::new() });
    }
    let cost = of.iter().filter_map(|e| e.data["cost_usd"].as_f64()).reduce(|a, b| a + b);
    let why = e.data["error"].as_str();
    let first = |s: &str| s.lines().next().unwrap_or_default().to_string();
    // 原因有好几行，或有测不了的，收在下面
    let left_out = of.iter().find_map(|e| e.data["left_out"].as_array()).into_iter().flatten().filter_map(|x| x.as_str());
    let detail = why.filter(|w| w.lines().count() > 1).into_iter().chain(left_out).collect::<Vec<_>>().join("\n");
    if let (Some(why), true) = (why, results.is_empty()) {
        return Some(LastRun { at: e.at, ok: false, summary: format!("没测成：{}", first(why)), cost_usd: cost, detail });
    }
    let mut summary = format!("{}通过 {passed}，失败 {failed}，判断不了 {unsure}", scope_label(e));
    let left = (e.data["planned"].as_u64().unwrap_or(0) as usize).saturating_sub(results.len());
    if left > 0 {
        summary.push_str(&format!("，还有 {left} 条没测"));
    }
    if let Some(why) = why {
        summary.push_str(&format!("。中途停下：{}", first(why)));
    }
    Some(LastRun { at: e.at, ok: failed == 0 && unsure == 0 && left == 0 && why.is_none(), summary, cost_usd: cost, detail })
}

/// 每个业务功能（用例文件）里有哪些用例，按文件名和文件里的顺序。
pub(crate) fn by_feature(root: &Path) -> Result<Vec<(String, Vec<Case>)>> {
    let all = Repo::open(root)?.cases()?;
    grouped(root, &all).map(|g| g.into_iter().map(|(name, _, cases)| (name, cases)).collect())
}

/// （业务功能名，文件，用例）。
fn grouped(root: &Path, all: &[Case]) -> Result<Vec<(String, String, Vec<Case>)>> {
    case_files(root)?
        .into_iter()
        .map(|path| {
            let text = std::fs::read_to_string(root.join(&path))?;
            let name = Path::new(&path).file_stem().and_then(|f| f.to_str()).unwrap_or_default().to_string();
            let cases = all.iter().filter(|c| text.lines().any(|l| l.strip_prefix("## ").is_some_and(|h| h.split_whitespace().next() == Some(c.id.as_str())))).cloned().collect();
            Ok((name, path, cases))
        })
        .collect()
}

/// `docs/用例` 下的 Markdown 文件（相对项目目录），按文件名排序。
fn case_files(root: &Path) -> Result<Vec<String>> {
    let dir = root.join("docs/用例");
    let Ok(entries) = std::fs::read_dir(&dir) else { return Ok(Vec::new()) };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .filter(|n| n.ends_with(".md") && !n.starts_with('.'))
        .collect();
    names.sort();
    Ok(names.into_iter().map(|n| format!("docs/用例/{n}")).collect())
}

/// 在项目主目录跑单元测试，记下范围内自动用例的结果。不改任何文件、不改状态；测试失败不算出错。
/// 没跑成时原因也记进事件（用例页从那里读），再把错误交给调用方。
pub async fn run(app: &mut AppData, project: &Project, scope: &Scope, observer: &dyn Observer) -> Result<()> {
    let mut whole_run = None;
    let outcome = async {
        let auto: Vec<_> = Repo::open(&project.path)?.cases()?.into_iter().filter(|c| c.verify == Verify::Auto && c.kind == CaseKind::Unit && scope.includes(c)).collect();
        // 跑全部时不要求有带编号的单元用例：项目自己的测试照样跑，只记总结果
        let whole = *scope == Scope::All && implement::unit_command(&project.path)?.is_some();
        if auto.is_empty() && !whole {
            match scope {
                Scope::All => bail!("主分支上还没有要跑单元测试的用例"),
                Scope::Requirement(id) => bail!("主分支上需求 {id} 没有要跑单元测试的用例"),
                Scope::Case(id) => bail!("用例 {id} 不在主分支上，或者不是自动验证的单元用例（集成用例由 AI 测）"),
            }
        }
        let _turn = crate::turn::wait(app.root(), &project.id, UNIT_TEST, crate::turn::Queue::Tests, observer).await?;
        whole_run = crate::unit::Whole::before(project);
        let run = implement::run_unit(app.root(), &project.id, UNIT_TEST, &project.path, &auto).await?;
        if let Some(whole) = &mut whole_run {
            whole.again(project, UNIT_TEST).await;
        }
        Ok(run)
    }
    .await;
    let scope = scope.to_json();
    let data = match &outcome {
        // 没跑起来时不记每条的结果，免得把上次的结果盖成“没有结果”，只记原因
        Ok(run) if run.not_run.is_some() => json!({"layer": "unit", "results": {}, "commands": [run.command], "not_run": run.not_run, "scope": scope}),
        Ok(run) => json!({"layer": "unit", "results": run.results, "commands": [run.command], "ok": run.ok, "total": run.total, "detail": run.detail, "scope": scope}),
        Err(e) => json!({"layer": "unit", "error": format!("{e:#}"), "scope": scope}),
    };
    app.append_event(EVENT, Some(&project.id), data)?;
    // 跑完了（过没过都算）才取每条的结果；半路停下的报告不全
    let saved = match (&outcome, whole_run) {
        (Ok(_), Some(run)) => run.save(app, project).await,
        _ => Ok(()),
    };
    observer.changed();
    outcome?;
    saved
}
