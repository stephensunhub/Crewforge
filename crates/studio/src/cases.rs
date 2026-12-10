//! 用例视图：整个项目的用例，按业务功能（`docs/用例/<业务功能>.md`）分组，也可按需求看；每条带最近一次运行的结果和时间、挂在它下面的 bug。
//! 读的是项目主目录（主分支）；还没批准的用例在对应需求里看。
//! 三级运行：一条用例、一个需求的用例、全部用例；每级都分两层（单元 / 集成，见 `implement::Layer`）各自跑。
//! 在主目录跑，结果记 `all_case_results` 事件（带层和运行范围），和需求里“运行测试”的结果分开记。
//! 测试命令是项目自己写的一整条，系统没法只跑一条：跑一条也是跑一遍这一层的全部，只记这一条的结果。

use crate::flow::Observer;
use crate::implement::{self, Layer};
use anyhow::{Result, bail};
use crewforge_store::app::{AppData, Project};
use crewforge_store::repo::{CaseKind, Repo, Verify};
use serde::Serialize;
use serde_json::json;
use std::path::Path;

pub const EVENT: &str = "all_case_results";

/// 运行哪些用例。
#[derive(Debug, Clone, PartialEq)]
pub enum Scope {
    All,
    Requirement(String),
    Case(String),
}

#[derive(Debug, Clone, Serialize)]
pub struct View {
    pub groups: Vec<Group>,
    /// 用例里出现过的需求（编号、名称），按编号排；名称找不到时是空
    pub requirements: Vec<RequirementRef>,
    /// 上次运行全部测试的时间（Unix 毫秒），没运行过是 0
    pub run_at: i64,
    /// 用例格式写坏时的原因；这时 groups 是空的
    pub error: String,
    /// 每一层最近一次没跑成或没跑起来的原因（“单元：…”“集成：…”）；那一层之后跑成了就没有
    pub run_errors: Vec<String>,
    /// 每一层最近一次运行的概况，给按钮旁边显示；没跑过的层没有
    pub last_runs: Vec<LastRun>,
    /// 项目的集成测试支不支持“显示界面”（见 `implement::HEADED_ENV`）
    pub headed_supported: bool,
    /// 最近一次“让 AI 测”的概况；没测过是 None
    pub ai_last: Option<AiLast>,
}

/// 最近一次“让 AI 测”的概况。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AiLast {
    pub at: i64,
    /// “通过 5，失败 1，判断不了 2”，或“没测成：原因”
    pub summary: String,
    pub ok: bool,
    /// 花了多少（美元）；不知道是 None
    pub cost_usd: Option<f64>,
}

/// 一层最近一次运行的概况。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LastRun {
    /// unit | integration
    pub layer: String,
    pub at: i64,
    /// 跑成了而且没有失败的
    pub ok: bool,
    /// 一句话：“通过 30，失败 4，没有结果 2”，或“没跑起来”“没跑成”和原因的第一行
    pub summary: String,
}

/// 一层的最近一次结果。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct LayerResult {
    /// 通过 | 失败 | 没有结果；这一层还没跑到过这条是空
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
    /// 声明的那一层（集成 / 单元）最近一次的结果：通过 | 失败 | 没有结果；还没跑过是空
    pub result: String,
    /// 声明的那一层最近一次跑到它的时间（Unix 毫秒），还没跑过是 0
    pub run_at: i64,
    pub unit: LayerResult,
    pub integration: LayerResult,
    /// 最近一次 AI 测试的判断（只作参考）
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
    let repo = Repo::open(&project.path)?;
    // 没有层的旧记录（两层混着跑的）不用
    let runs: Vec<_> = app.events()?.events.into_iter().filter(|e| e.kind == EVENT && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["layer"].is_string()).collect();
    let run_errors = run_errors(&runs);
    let run_at = runs.iter().rev().find(|e| e.data["error"].is_null()).map_or(0, |e| e.at);
    let last = |case: &str, layer: Layer| last_result(&runs, case, layer);
    let ai_runs: Vec<_> = app.events()?.events.into_iter().filter(|e| e.kind == crate::ai_test::EVENT && e.project_id.as_deref() == Some(project.id.as_str())).collect();
    let ai_last = ai_runs.last().map(|e| {
        if let Some(why) = e.data["error"].as_str() {
            return AiLast { at: e.at, summary: format!("没测成：{}", why.lines().next().unwrap_or_default()), ok: false, cost_usd: None };
        }
        let results: Vec<&str> = e.data["results"].as_object().map(|m| m.values().filter_map(|v| v["result"].as_str()).collect()).unwrap_or_default();
        let count = |r: &str| results.iter().filter(|x| **x == r).count();
        let (passed, failed, unsure) = (count(crate::ai_test::PASSED), count(crate::ai_test::FAILED), count(crate::ai_test::UNSURE));
        AiLast { at: e.at, summary: format!("通过 {passed}，失败 {failed}，判断不了 {unsure}"), ok: failed == 0 && unsure == 0, cost_usd: e.data["cost_usd"].as_f64() }
    });
    // 用例格式写坏时别让整页打不开，原因显示在页面上
    let cases = match repo.cases() {
        Ok(all) => all,
        Err(e) => return Ok(View { groups: Vec::new(), requirements: Vec::new(), run_at, error: format!("{e:#}"), run_errors, last_runs: last_runs(&runs, &[]), headed_supported: implement::headed_supported(&project.path), ai_last }),
    };
    let declared: Vec<(String, Layer)> = cases.iter().map(|c| (c.id.clone(), Layer::of(c.kind))).collect();
    let last_runs = last_runs(&runs, &declared);
    let summaries = crate::flow::list(app.root(), project).unwrap_or_default();
    let mut ids: Vec<String> = cases.iter().flat_map(|c| c.requirements.clone()).collect();
    ids.sort();
    ids.dedup();
    let requirements = ids.into_iter().map(|id| RequirementRef { name: summaries.iter().find(|s| s.id == id).map(|s| s.name.clone()).unwrap_or_default(), id }).collect();
    let bugs = repo.bugs().unwrap_or_default();
    let mut groups: Vec<Group> = Vec::new();
    for path in case_files(&project.path)? {
        let text = std::fs::read_to_string(project.path.join(&path))?;
        let name = Path::new(&path).file_stem().and_then(|f| f.to_str()).unwrap_or_default().to_string();
        let items = cases
            .iter()
            .filter(|c| text.lines().any(|l| l.strip_prefix("## ").is_some_and(|h| h.split_whitespace().next() == Some(c.id.as_str()))))
            .map(|c| Item {
                id: c.id.clone(),
                title: c.title.clone(),
                kind: if c.kind == CaseKind::Integration { "集成" } else { "单元" }.into(),
                verify: if c.verify == Verify::Manual { "人工" } else { "自动" }.into(),
                requirements: c.requirements.clone(),
                body: c.body.clone(),
                result: last(&c.id, Layer::of(c.kind)).result,
                run_at: last(&c.id, Layer::of(c.kind)).at,
                unit: last(&c.id, Layer::Unit),
                integration: last(&c.id, Layer::Integration),
                ai: crate::ai_test::latest(&ai_runs, &c.id),
                bugs: bugs
                    .iter()
                    .filter(|b| b.case.split(|ch: char| !(ch.is_alphanumeric() || ch == '-')).any(|w| w == c.id))
                    .map(|b| BugRef { id: b.id.clone(), name: b.name.clone(), status: b.status.clone() })
                    .collect(),
            })
            .collect();
        groups.push(Group { name, path, items });
    }
    Ok(View { groups, requirements, run_at, error: String::new(), run_errors, last_runs, headed_supported: implement::headed_supported(&project.path), ai_last })
}

/// 这条用例在这一层最近一次的结果（跑一条、跑一个需求的那次只含部分用例，所以按用例找）。
pub(crate) fn last_result(runs: &[crewforge_store::app::Event], case: &str, layer: Layer) -> LayerResult {
    runs.iter()
        .rev()
        .filter(|e| e.data["layer"] == layer.key())
        .find_map(|e| e.data["results"][case].as_str().map(|r| LayerResult { result: r.to_string(), at: e.at }))
        .unwrap_or_default()
}

/// 每一层最近一次运行的概况。通过、失败只数声明在这一层的用例（集成用例在单元层没有结果是正常的）；
/// `declared` 为空时数全部。
pub(crate) fn last_runs(runs: &[crewforge_store::app::Event], declared: &[(String, Layer)]) -> Vec<LastRun> {
    Layer::ALL
        .into_iter()
        .filter_map(|layer| {
            let e = runs.iter().rev().find(|e| e.data["layer"] == layer.key())?;
            let first_line = |s: &str| s.lines().next().unwrap_or_default().to_string();
            let (ok, summary) = if let Some(why) = e.data["error"].as_str() {
                (false, format!("没跑成：{}", first_line(why)))
            } else if let Some(why) = e.data["not_run"].as_str() {
                (false, first_line(why))
            } else {
                let mine = |id: &str| declared.is_empty() || declared.iter().any(|(c, l)| c == id && *l == layer);
                let results: Vec<&str> = e.data["results"].as_object().map(|m| m.iter().filter(|(id, _)| mine(id)).filter_map(|(_, v)| v.as_str()).collect()).unwrap_or_default();
                let count = |r: &str| results.iter().filter(|x| **x == r).count();
                let (passed, failed, unknown) = (count(crate::results::PASSED), count(crate::results::FAILED), count(crate::results::UNKNOWN));
                let mut summary = format!("通过 {passed}，失败 {failed}");
                if unknown > 0 {
                    summary.push_str(&format!("，没有结果 {unknown}"));
                }
                (failed == 0 && unknown == 0, summary)
            };
            Some(LastRun { layer: layer.key().into(), at: e.at, ok, summary })
        })
        .collect()
}

/// 每一层最近一次的记录如果没跑成（error）或没跑起来（not_run），给出原因。
pub(crate) fn run_errors(runs: &[crewforge_store::app::Event]) -> Vec<String> {
    Layer::ALL
        .into_iter()
        .filter_map(|layer| {
            let last = runs.iter().rev().find(|e| e.data["layer"] == layer.key())?;
            let why = last.data["error"].as_str().or_else(|| last.data["not_run"].as_str())?;
            Some(format!("{}：{why}", layer.name()))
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

/// 在项目主目录跑测试命令，记下范围内自动用例的结果。不改任何文件、不改状态；测试失败不算出错。
/// 没跑成时原因也记进事件（用例页从那里读），再把错误交给调用方。
/// `headed`：集成层用看得见的方式跑（见 `implement::HEADED_ENV`），人手动运行、要看着跑时用。
pub async fn run(app: &mut AppData, project: &Project, scope: &Scope, layer: Layer, headed: bool, observer: &dyn Observer) -> Result<()> {
    let outcome = async {
        let auto: Vec<_> = Repo::open(&project.path)?
            .cases()?
            .into_iter()
            .filter(|c| c.verify == Verify::Auto)
            .filter(|c| match scope {
                Scope::All => true,
                Scope::Requirement(id) => c.requirements.contains(id),
                Scope::Case(id) => &c.id == id,
            })
            .collect();
        if auto.is_empty() {
            match scope {
                Scope::All => bail!("主分支上还没有要自动验证的用例"),
                Scope::Requirement(id) => bail!("主分支上需求 {id} 没有要自动验证的用例"),
                Scope::Case(id) => bail!("用例 {id} 不在主分支上，或者是人工验证的"),
            }
        }
        implement::run_layer_with(&project.path, &auto, layer, headed).await
    }
    .await;
    let scope = match scope {
        Scope::All => json!({"kind": "all"}),
        Scope::Requirement(id) => json!({"kind": "requirement", "id": id}),
        Scope::Case(id) => json!({"kind": "case", "id": id}),
    };
    let data = match &outcome {
        // 没跑起来时不记每条的结果，免得把上次的结果盖成“没有结果”，只记原因
        Ok(run) if run.not_run.is_some() => json!({"layer": layer.key(), "results": {}, "commands": [run.command], "not_run": run.not_run, "scope": scope}),
        Ok(run) => json!({"layer": layer.key(), "results": run.results, "commands": [run.command], "scope": scope}),
        Err(e) => json!({"layer": layer.key(), "error": format!("{e:#}"), "scope": scope}),
    };
    app.append_event(EVENT, Some(&project.id), data)?;
    observer.changed();
    outcome.map(|_| ())
}
