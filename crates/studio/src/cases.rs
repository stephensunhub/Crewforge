//! 用例视图：整个项目的用例，按业务功能（`docs/用例/<业务功能>.md`）分组，也可按需求看；每条带最近一次运行的结果和时间、挂在它下面的 bug。
//! 读的是项目主目录（主分支）；还没批准的用例在对应需求里看。
//! 三级运行：一条用例、一个需求的用例、全部用例，都在主目录跑测试命令，结果记 `all_case_results` 事件（带运行范围），
//! 和需求里“运行测试”的结果分开记。测试命令是项目自己写的一整条，系统没法只跑一条：跑一条也是跑一遍全部，只记这一条的结果。

use crate::flow::Observer;
use crate::implement;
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
    /// 上次运行全部测试没跑成的原因（没接入测试命令、编译没过等）；之后跑成了就是空
    pub run_error: String,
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
    /// 最近一次运行到这条用例的结果：通过 | 失败 | 没有结果；还没跑过是空
    pub result: String,
    /// 最近一次运行到这条用例的时间（Unix 毫秒），还没跑过是 0
    pub run_at: i64,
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
    let runs: Vec<_> = app.events()?.events.into_iter().filter(|e| e.kind == EVENT && e.project_id.as_deref() == Some(project.id.as_str())).collect();
    let run_error = runs.last().and_then(|e| e.data["error"].as_str()).unwrap_or_default().to_string();
    let run_at = runs.iter().rev().find(|e| e.data["error"].is_null()).map_or(0, |e| e.at);
    // 每条用例取最近一次跑到它的那次（跑一条、跑一个需求的只含部分用例）
    let last = |case: &str| runs.iter().rev().find_map(|e| e.data["results"][case].as_str().map(|r| (r.to_string(), e.at))).unwrap_or_default();
    // 用例格式写坏时别让整页打不开，原因显示在页面上
    let cases = match repo.cases() {
        Ok(all) => all,
        Err(e) => return Ok(View { groups: Vec::new(), requirements: Vec::new(), run_at, error: format!("{e:#}"), run_error }),
    };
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
                result: last(&c.id).0,
                run_at: last(&c.id).1,
                bugs: bugs
                    .iter()
                    .filter(|b| b.case.split(|ch: char| !(ch.is_alphanumeric() || ch == '-')).any(|w| w == c.id))
                    .map(|b| BugRef { id: b.id.clone(), name: b.name.clone(), status: b.status.clone() })
                    .collect(),
            })
            .collect();
        groups.push(Group { name, path, items });
    }
    Ok(View { groups, requirements, run_at, error: String::new(), run_error })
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
pub async fn run(app: &mut AppData, project: &Project, scope: &Scope, observer: &dyn Observer) -> Result<()> {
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
        implement::run_tests(&project.path, &auto).await
    }
    .await;
    let scope = match scope {
        Scope::All => json!({"kind": "all"}),
        Scope::Requirement(id) => json!({"kind": "requirement", "id": id}),
        Scope::Case(id) => json!({"kind": "case", "id": id}),
    };
    let data = match &outcome {
        Ok((results, commands)) => json!({"results": results, "commands": commands, "scope": scope}),
        Err(e) => json!({"error": format!("{e:#}"), "scope": scope}),
    };
    app.append_event(EVENT, Some(&project.id), data)?;
    observer.changed();
    outcome.map(|_| ())
}
