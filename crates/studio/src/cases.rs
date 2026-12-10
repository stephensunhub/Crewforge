//! 用例视图：整个项目的用例，按业务功能（`docs/用例/<业务功能>.md`）分组，带上次运行全部测试的结果和挂在用例下的 bug。
//! 读的是项目主目录（主分支）；还没批准的用例在对应需求里看。
//! “运行全部测试”在主目录跑测试命令，结果记 `all_case_results` 事件，和需求里“运行测试”的结果分开记。

use crate::flow::Observer;
use crate::implement;
use anyhow::{Result, bail};
use crewforge_store::app::{AppData, Project};
use crewforge_store::repo::{CaseKind, Repo, Verify};
use serde::Serialize;
use serde_json::json;
use std::path::Path;

pub const EVENT: &str = "all_case_results";

#[derive(Debug, Clone, Serialize)]
pub struct View {
    pub groups: Vec<Group>,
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
    /// 上次运行全部测试的结果：通过 | 失败 | 没有结果；还没运行过、或那次运行时还没有这条用例是空
    pub result: String,
    pub bugs: Vec<BugRef>,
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
    let last_run = runs.into_iter().rev().find(|e| e.data["error"].is_null());
    let run_at = last_run.as_ref().map(|e| e.at).unwrap_or(0);
    // 用例格式写坏时别让整页打不开，原因显示在页面上
    let cases = match repo.cases() {
        Ok(all) => all,
        Err(e) => return Ok(View { groups: Vec::new(), run_at, error: format!("{e:#}"), run_error }),
    };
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
                result: last_run.as_ref().and_then(|e| e.data["results"][c.id.as_str()].as_str()).unwrap_or_default().into(),
                bugs: bugs
                    .iter()
                    .filter(|b| b.case.split(|ch: char| !(ch.is_alphanumeric() || ch == '-')).any(|w| w == c.id))
                    .map(|b| BugRef { id: b.id.clone(), name: b.name.clone(), status: b.status.clone() })
                    .collect(),
            })
            .collect();
        groups.push(Group { name, path, items });
    }
    Ok(View { groups, run_at, error: String::new(), run_error })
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

/// 在项目主目录跑测试命令，记下全部自动用例的结果。不改任何文件、不改状态；测试失败不算出错。
/// 没跑成时原因也记进事件（用例页从那里读），再把错误交给调用方。
pub async fn run(app: &mut AppData, project: &Project, observer: &dyn Observer) -> Result<()> {
    let outcome = async {
        let auto: Vec<_> = Repo::open(&project.path)?.cases()?.into_iter().filter(|c| c.verify == Verify::Auto).collect();
        if auto.is_empty() {
            bail!("主分支上还没有要自动验证的用例");
        }
        implement::run_tests(&project.path, &auto).await
    }
    .await;
    let data = match &outcome {
        Ok((results, commands)) => json!({"results": results, "commands": commands}),
        Err(e) => json!({"error": format!("{e:#}")}),
    };
    app.append_event(EVENT, Some(&project.id), data)?;
    observer.changed();
    outcome.map(|_| ())
}
