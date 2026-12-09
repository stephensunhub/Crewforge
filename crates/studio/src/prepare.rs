//! 项目准备：先和架构师对话定下技术栈和总体架构；确认后写进总体设计和技术地图并合进主分支。
//! 新项目必须做完这一步才能提需求；已经有技术地图或设计文档的老项目不拦，但仍可以补写总体设计。

use crate::flow::{self, Observer};
use crate::role::Role;
use crate::session::{self, Approver, Mode, Outcome, PREPARE, Request, git, prepare_worktree};
use anyhow::{Result, bail};
use crewforge_store::app::{AppData, Project};
use crewforge_store::maps::{OVERALL, OVERALL_FORMAT, overall_problems};
use serde::Serialize;
use serde_json::json;

#[derive(Debug, Clone, Serialize)]
pub struct Message {
    /// 人 | 架构师
    pub from: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Preparation {
    /// 项目里已经有技术地图或技术设计
    pub documented: bool,
    /// 主分支上已经有总体设计（技术栈和总体架构）
    pub overall: bool,
    pub messages: Vec<Message>,
}

pub fn state(app: &AppData, project: &Project) -> Result<Preparation> {
    let documented = project.path.join("docs/技术地图.md").is_file()
        || std::fs::read_dir(project.path.join("docs/技术设计")).is_ok_and(|mut d| d.next().is_some());
    let overall = project.path.join(OVERALL).is_file();
    let messages = app
        .events()?
        .events
        .into_iter()
        .filter(|e| e.kind == "discussion" && e.project_id.as_deref() == Some(project.id.as_str()))
        .map(|e| Message { from: e.data["from"].as_str().unwrap_or_default().into(), text: e.data["text"].as_str().unwrap_or_default().into() })
        .collect();
    Ok(Preparation { documented, overall, messages })
}

/// 提需求、开对话之前：新项目要先做完项目准备。老项目（已有技术地图或设计）不拦。
pub fn ensure_ready(project: &Project) -> Result<()> {
    let documented = project.path.join("docs/技术地图.md").is_file()
        || std::fs::read_dir(project.path.join("docs/技术设计")).is_ok_and(|mut d| d.next().is_some());
    if !documented && !project.path.join(OVERALL).is_file() {
        bail!("这个项目还没有总体设计（技术栈和总体架构）。先在右边“准备”里和架构师定下来，再提需求");
    }
    Ok(())
}

fn record(app: &mut AppData, project: &Project, from: &str, text: &str) -> Result<()> {
    app.append_event("discussion", Some(&project.id), json!({"from": from, "text": text}))
}

/// 人说的话也记进执行记录，界面按时间顺序和架构师的回复排在一起（记录只给人看，流程不依赖）。
fn said(app: &AppData, project: &Project, text: &str) -> Result<()> {
    crate::transcript::append(app.root(), &project.id, PREPARE, "human", "", json!({"text": text}))
}

async fn turn<A: Approver>(app: &mut AppData, project: &Project, instruction: &str, mode: Mode, approver: &A, observer: &dyn Observer) -> Result<Outcome> {
    let request = Request { project, target: PREPARE, role: Role::Architect, instruction, mode, purpose: "discuss" };
    let out = session::run(app, &request, approver, &|event| observer.event(Role::Architect, event)).await?;
    if out.result.is_error {
        bail!("架构师的会话以错误结束（{}）", out.result.subtype);
    }
    Ok(out)
}

/// 人说一句，架构师回一句。这一阶段只讨论，不改文件。
pub async fn discuss<A: Approver>(app: &mut AppData, project: &Project, message: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let first = state(app, project)?.messages.is_empty();
    record(app, project, "人", message)?;
    said(app, project, message)?;
    observer.changed();
    let instruction = if first {
        format!("我们先把这个项目的技术栈和架构定下来。现在只讨论，不要改任何文件。给出你建议的方案（技术栈、模块划分、怎么测试），并列出需要我决定的问题，一次问清楚。\n\n我的想法：\n{message}")
    } else {
        format!("{message}\n\n（继续讨论，先不要改文件。）")
    };
    let out = turn(app, project, &instruction, Mode::ReadOnly, approver, observer).await?;
    record(app, project, "架构师", &out.result.text)?;
    observer.changed();
    Ok(())
}

/// 确认讨论结果：架构师写进技术地图和技术设计，合进主分支。
pub async fn confirm<A: Approver>(app: &mut AppData, project: &Project, approver: &A, observer: &dyn Observer) -> Result<()> {
    if state(app, project)?.messages.is_empty() {
        bail!("还没有讨论过");
    }
    said(app, project, "确认，写进文档")?;
    let instruction = format!(
        "我确认按上面讨论的结果执行。写两份文档：\n\
         1. {OVERALL}：项目级的总体设计。\n{OVERALL_FORMAT}\n\
         2. docs/技术地图.md：模块职责与非职责、依赖方向、设计约束；需要展开的主题写到 docs/技术设计/ 下。\n\
         只写文档。"
    );
    let out = turn(app, project, &instruction, Mode::Normal, approver, observer).await?;
    if !out.forbidden.is_empty() {
        bail!("架构师改了不该改的文件，没有提交：{}", out.forbidden.join("、"));
    }
    let (worktree, branch) = prepare_worktree(app.root(), &project.path, PREPARE).await?;
    let base = git(&project.path, &["branch", "--show-current"]).await?;
    let changed = git(&worktree, &["diff", "--name-only", &format!("{base}...{branch}")]).await?;
    if !changed.lines().any(|p| p.starts_with("docs/")) {
        bail!("架构师没有写出文档。它的回复：{}", out.result.text);
    }
    // 总体设计格式不对就不合并：讨论或补充意见后可以再确认
    let written = std::fs::read_to_string(worktree.join(OVERALL)).ok();
    let problems = match &written {
        Some(text) => overall_problems(text),
        None => vec![format!("没有写 {OVERALL}")],
    };
    if !problems.is_empty() {
        bail!("总体设计还不合格，没有合并：\n- {}\n补充意见让架构师改，再点确认", problems.join("\n- "));
    }
    flow::merge(project, &branch, "项目准备：总体设计、技术地图和设计").await?;
    record(app, project, "架构师", &out.result.text)?;
    observer.changed();
    Ok(())
}
