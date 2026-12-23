//! 架构会话：项目级的基础设施和总体架构只能在这里讨论和修改。
//!
//! 一个项目只有一个架构会话，一直续用（会话大了就压缩，不换新的），选型的来龙去脉集中在里面。
//! 它有自己的工作区和分支 `arch`，不和任何需求的工作区混在一起。架构师只能改 `docs/技术设计/` 和 `docs/技术地图.md`；
//! 改动停在分支上，列给人看，同意后才合进主分支。总体设计 `docs/技术设计/总体设计.md` 只有这里能改。

use crate::flow::{self, Observer};
use crate::implement::{self, Work};
use crate::role::Role;
use crate::session::{self, ARCH, Approver, Mode, Request, git};
use anyhow::{Context, Result, bail};
use crewforge_store::app::{AppData, Project};
use crewforge_store::maps::{self, OVERALL};
use serde::Serialize;
use serde_json::json;

/// 改出来的文档格式不合格时，让架构师改几次。
const ATTEMPTS: usize = 2;
/// 随视图给界面的改动内容上限（字符）。
const DIFF_LIMIT: usize = 100_000;

#[derive(Debug, Clone, Serialize)]
pub struct Message {
    /// 人 | 架构师 | 系统
    pub from: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct View {
    pub messages: Vec<Message>,
    /// 还没合进主分支的改动涉及的文件；空表示没有等人看的改动
    pub files: Vec<String>,
    /// 这些改动的内容
    pub diff: String,
    /// 最近一次执行失败的原因
    pub error: String,
    /// 已经有会话了（压缩只对已有的会话有意义）
    pub has_session: bool,
    /// 等你批准的改动里有总体设计时，它的内容：主分支上还没有的时候，“总体设计”标签显示这份草稿
    pub draft: Option<crate::docs::DocFile>,
    /// 要不要搭项目骨架：单元门禁已经接入，或项目是导入进来的（工程本来就有）就不用
    pub needs_scaffold: bool,
}

fn say(app: &mut AppData, project: &Project, from: &str, text: &str) -> Result<()> {
    // 人的话和架构师的回复已经在执行记录里，这里只补系统消息
    if from == "系统" {
        crate::transcript::append(app.root(), &project.id, ARCH, "note", "", json!({"text": text}))?;
    }
    app.append_event("arch_message", Some(&project.id), json!({"from": from, "text": text}))
}

fn has_session(app: &AppData, project: &Project) -> Result<bool> {
    Ok(app.events()?.events.iter().any(|e| e.kind == "session_ready" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["target"] == ARCH))
}

/// 架构工作区里还没进主分支的改动文件。工作区还没建过就没有。
async fn unmerged(app: &AppData, project: &Project) -> Result<Vec<String>> {
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(app.root()).worktree_path(&project.path, ARCH);
    if !worktree.join(".git").exists() {
        return Ok(Vec::new());
    }
    let base = git(&project.path, &["branch", "--show-current"]).await?;
    let text = git(&worktree, &["diff", "--name-only", "--no-renames", &format!("{base}...HEAD")]).await?;
    Ok(text.lines().map(str::to_string).collect())
}

pub async fn view(app: &AppData, project: &Project) -> Result<View> {
    let messages = app
        .events()?
        .events
        .into_iter()
        .filter(|e| e.kind == "arch_message" && e.project_id.as_deref() == Some(project.id.as_str()))
        .map(|e| Message { from: e.data["from"].as_str().unwrap_or_default().into(), text: e.data["text"].as_str().unwrap_or_default().into() })
        .collect();
    let files = unmerged(app, project).await?;
    let diff = if files.is_empty() {
        String::new()
    } else {
        let worktree = crewforge_engine::workspace::WorkspaceManager::new(app.root()).worktree_path(&project.path, ARCH);
        let base = git(&project.path, &["branch", "--show-current"]).await?;
        git(&worktree, &["diff", &format!("{base}...HEAD")]).await?.chars().take(DIFF_LIMIT).collect()
    };
    let draft = if files.iter().any(|f| f == OVERALL) {
        let worktree = crewforge_engine::workspace::WorkspaceManager::new(app.root()).worktree_path(&project.path, ARCH);
        std::fs::read_to_string(worktree.join(OVERALL)).ok().map(|content| crate::docs::DocFile {
            path: OVERALL.into(),
            group: "总体设计草稿".into(),
            map: crate::docs::doc_map(OVERALL, &content),
            content,
        })
    } else {
        None
    };
    Ok(View { messages, files, diff, error: flow::stopped_because(app, project, ARCH)?.unwrap_or_default(), has_session: has_session(app, project)?, draft, needs_scaffold: needs_scaffold(app, project)? })
}

fn needs_scaffold(app: &AppData, project: &Project) -> Result<bool> {
    // 门禁配置读不出来时照旧提示，具体的错误在规范页看
    let wired = implement::gate(&project.path).is_ok_and(|g| g.is_some());
    Ok(!wired && !crate::import::imported(app, project)?)
}

/// 架构师改过的文档里不合格的格式；没写的不算问题。
fn problems(worktree: &std::path::Path) -> Vec<String> {
    let mut found = maps::problems(worktree);
    if let Ok(text) = std::fs::read_to_string(worktree.join(OVERALL)) {
        found.extend(maps::overall_problems(&text).into_iter().map(|p| format!("{OVERALL}：{p}")));
    }
    found
}

/// 说一句；架构师在同一个会话里回复，必要时改文档。
pub async fn send<A: Approver>(app: &mut AppData, project: &Project, message: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    say(app, project, "人", message)?;
    observer.changed();
    let result = turn(app, project, message, approver, observer).await;
    flow::record(app, project, ARCH, result, observer)
}

async fn turn<A: Approver>(app: &mut AppData, project: &Project, message: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let work = Work::open(app, project, ARCH).await?;
    // 上次执行中断留下改动时先不并主分支，让架构师接着处理
    if git(&work.worktree, &["status", "--porcelain"]).await?.is_empty() {
        implement::sync_with_base(&work).await?;
    }
    let mut instruction = message.to_string();
    for attempt in 1..=ATTEMPTS {
        let request = Request { project, target: ARCH, role: Role::Architect, instruction: &instruction, mode: Mode::Arch, purpose: "arch" };
        let out = session::run(app, &request, approver, &|event| observer.event(Role::Architect, event)).await?;
        if !out.forbidden.is_empty() {
            bail!("架构师改了不该改的文件，没有提交：{}", out.forbidden.join("、"));
        }
        if out.result.is_error {
            bail!("架构师的会话以错误结束：{}", out.result.error_reason());
        }
        say(app, project, "架构师", &out.result.text)?;
        // 每一轮结束都明说改了什么：只看架构师的回复，看不出它有没有动文件
        let waiting = unmerged(app, project).await?;
        let summary = if out.changed.is_empty() && !waiting.is_empty() {
            // 这一轮没动，但之前改的还没写进项目：不能说“没有变化”，免得以为什么都没做
            format!("这一轮没有新的改动。之前改的 {} 还没写进项目，等你看过后点“看过了，写进项目”。", waiting.join("、"))
        } else if out.changed.is_empty() {
            "这一轮没有改动任何文件（架构师只是回复或提问），项目里的文档没有变化。".to_string()
        } else {
            format!("这一轮改了：{}。这些改动还没写进项目，在下面看对比，同意后点“看过了，写进项目”。", out.changed.join("、"))
        };
        say(app, project, "系统", &summary)?;
        observer.changed();
        let found = problems(&work.worktree);
        if found.is_empty() {
            return Ok(());
        }
        if attempt == ATTEMPTS {
            bail!("改过的文档格式还不合格，改动留在架构工作区，补充意见后继续：\n- {}", found.join("\n- "));
        }
        instruction = format!("系统检查没通过，请改文档（地图或总体设计）：\n{}", found.join("\n"));
        say(app, project, "系统", &instruction)?;
    }
    Ok(())
}

/// 看过改动后同意合并。
pub async fn accept(app: &mut AppData, project: &Project, observer: &dyn Observer) -> Result<()> {
    let result = async {
        let work = Work::open(app, project, ARCH).await?;
        if unmerged(app, project).await?.is_empty() {
            bail!("现在没有等你看的改动");
        }
        flow::ensure_clean(&work.worktree).await?;
        // 看改动期间主分支可能变了，合并前重新核对
        implement::sync_with_base(&work).await?;
        let found = problems(&work.worktree);
        if !found.is_empty() {
            bail!("文档格式还不合格，不能合并：\n- {}", found.join("\n- "));
        }
        let files = unmerged(app, project).await?;
        let title: String = app
            .events()?
            .events
            .iter()
            .rev()
            .find(|e| e.kind == "arch_message" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["from"] == "人")
            .and_then(|e| e.data["text"].as_str())
            .unwrap_or_default()
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(50)
            .collect();
        flow::merge(project, &work.branch, &format!("架构修改：{title}")).await?;
        app.append_event("arch_merged", Some(&project.id), json!({"files": files}))?;
        say(app, project, "系统", &format!("已合进主分支：{}", files.join("、")))
    }
    .await;
    flow::record(app, project, ARCH, result, observer)
}

/// 放弃还没合并的改动：架构分支回到主分支的样子。会话本身和讨论记录不动。
pub async fn discard(app: &mut AppData, project: &Project) -> Result<()> {
    let work = Work::open(app, project, ARCH).await?;
    if unmerged(app, project).await?.is_empty() && git(&work.worktree, &["status", "--porcelain"]).await?.is_empty() {
        bail!("没有要放弃的改动");
    }
    git(&work.worktree, &["reset", "-q", "--hard", &work.base]).await?;
    say(app, project, "系统", "已放弃这次的改动，架构工作区回到主分支的样子。")
}

/// 压缩架构会话的上下文，会话继续沿用。平时靠 Claude Code 自己的自动压缩，这是手动触发。
pub async fn compact<A: Approver>(app: &mut AppData, project: &Project, approver: &A, observer: &dyn Observer) -> Result<()> {
    let result = async {
        if !has_session(app, project)? {
            bail!("还没有架构会话，不需要压缩");
        }
        let request = Request { project, target: ARCH, role: Role::Architect, instruction: "/compact", mode: Mode::ReadOnly, purpose: "compact" };
        let out = session::run(app, &request, approver, &|event| observer.event(Role::Architect, event)).await?;
        if out.result.is_error {
            bail!("压缩失败（{}）", out.result.subtype);
        }
        say(app, project, "系统", "已压缩上下文，会话继续沿用。")
    }
    .await
    .context("压缩架构会话");
    flow::record(app, project, ARCH, result, observer)
}
