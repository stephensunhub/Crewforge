//! spec 流程（设计第 5.1 节的 1～4 步）：架构师写设计 → 开发复核 → 测试写用例 → 人批准 → 架构师拆任务。
//!
//! 进度写在需求文件的“状态”里，只由系统改。各步在需求分支上进行；批准时设计和用例合进主分支，
//! 拆完任务后任务清单也合进主分支。系统自动接着往下走，只在“待批准”停下。

use crate::role::Role;
use crate::session::{self, Approver, Mode, Outcome, Request, git, prepare_worktree};
use anyhow::{Context, Result, bail};
use crewforge_engine::provider::claude::AgentEvent;
use crewforge_engine::workspace::WorkspaceManager;
use crewforge_store::app::{AppData, Project};
use crewforge_store::repo::{NewRequirement, Repo, Requirement, Task, TaskState};
use serde::Serialize;
use serde_json::json;
use std::path::{Path, PathBuf};

pub const DESIGN: &str = "设计";
pub const REVIEW: &str = "复核";
pub const CASES: &str = "用例";
pub const APPROVAL: &str = "待批准";
pub const SPLIT: &str = "拆任务";
pub const READY: &str = "待实施";
pub const BUILDING: &str = "实施中";
pub const MERGE_REVIEW: &str = "待审";
pub const DONE: &str = "完成";

/// 宿主（界面）看进度用。
pub trait Observer: Sync {
    fn event(&self, role: Role, event: &AgentEvent);
    /// 状态或文件有变化，可以重新读取。
    fn changed(&self);
    /// 启动一次模型调用前问一下；自动推进用它限制次数。
    fn allow_call(&self) -> Result<()> {
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    pub id: String,
    pub name: String,
    pub level: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Doc {
    /// 仓库内相对路径
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskItem {
    pub id: String,
    pub title: String,
    pub state: String,
    pub cases: Vec<String>,
    pub depends: Vec<String>,
    /// 进行中时：写测试 | 实现
    pub phase: String,
    /// 阻塞原因
    pub blocked: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct View {
    pub summary: Summary,
    pub requirement: Doc,
    pub designs: Vec<Doc>,
    pub cases: Vec<Doc>,
    pub tasks: Vec<TaskItem>,
    /// 开发对设计的复核意见
    pub review: String,
    /// 最近一次停下的原因；之后又开始执行就清掉
    pub error: String,
    pub branch: String,
    /// 等人看过再合并时的改动内容
    pub diff: String,
    /// 本需求里用过的“文档无需更新”豁免，给人复核
    pub waivers: Vec<String>,
}

/// 建需求并提交到项目当前分支（会话的需求分支从这里拉出）。
pub async fn create_requirement(project: &Project, name: &str, level: &str, goal: &str) -> Result<Summary> {
    let requirement = Repo::open(&project.path)?.create_requirement(&NewRequirement {
        name: name.into(),
        level: level.into(),
        goal: goal.into(),
        ..Default::default()
    })?;
    commit_file(&project.path, &requirement.path, &format!("需求 {}：{}", requirement.id, requirement.name)).await?;
    Ok(summary(&requirement))
}

pub fn list(data_root: &Path, project: &Project) -> Result<Vec<Summary>> {
    Repo::open(&project.path)?
        .requirements()?
        .into_iter()
        .map(|r| {
            // 进行中的状态在需求分支上
            let repo = Repo::open(current_dir(data_root, project, &r.id))?;
            Ok(summary(&repo.requirement(&r.id).unwrap_or(r)))
        })
        .collect()
}

pub fn view(app: &AppData, project: &Project, id: &str) -> Result<View> {
    let dir = current_dir(app.root(), project, id);
    let repo = Repo::open(&dir)?;
    let requirement = repo.requirement(id)?;
    let doc = |path: &Path| -> Result<Doc> {
        let relative = path.strip_prefix(&dir).unwrap_or(path).to_string_lossy().into_owned();
        let content = std::fs::read_to_string(path).with_context(|| format!("无法读取 {relative}"))?;
        Ok(Doc { path: relative, content })
    };
    // 需求文件头记着它改动的设计和用例；还没记下时（流程中途）全部列出
    let in_dir = |name: &str, listed: &[String]| -> Result<Vec<Doc>> {
        let Ok(entries) = std::fs::read_dir(dir.join(name)) else { return Ok(Vec::new()) };
        let mut paths: Vec<PathBuf> = entries.filter_map(|e| Some(e.ok()?.path())).filter(|p| p.extension().is_some_and(|x| x == "md")).collect();
        paths.sort();
        let mut docs = Vec::new();
        for path in paths {
            let doc = doc(&path)?;
            let file = path.file_name().and_then(|f| f.to_str()).unwrap_or("");
            if listed.is_empty() || listed.iter().any(|l| l.contains(file) || doc.content.contains(l.as_str())) {
                docs.push(doc);
            }
        }
        Ok(docs)
    };
    let review = app
        .events()?
        .events
        .into_iter()
        .rev()
        .find(|e| e.kind == "review" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id)
        .and_then(|e| e.data["text"].as_str().map(str::to_string))
        .unwrap_or_default();
    let error = stopped_because(app, project, id)?.unwrap_or_default();
    Ok(View {
        summary: summary(&requirement),
        requirement: doc(&requirement.path)?,
        designs: in_dir("docs/技术设计", &requirement.designs)?,
        cases: in_dir("docs/用例", &requirement.cases)?,
        tasks: {
            let events = app.events()?.events;
            repo.tasks(id)?
                .into_iter()
                .map(|t| {
                    let phase = events
                        .iter()
                        .rev()
                        .find(|e| e.kind == "task_phase" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["task"] == t.id.as_str())
                        .and_then(|e| e.data["phase"].as_str());
                    task_item(t, phase)
                })
                .collect()
        },
        review,
        error,
        branch: format!("req/{id}"),
        diff: String::new(),
        waivers: app
            .events()?
            .events
            .into_iter()
            .filter(|e| e.kind == "waiver" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id)
            .filter_map(|e| e.data["text"].as_str().map(str::to_string))
            .collect(),
    })
}

/// 最近一次停下的原因；之后又开始执行过就没有。
pub(crate) fn stopped_because(app: &AppData, project: &Project, id: &str) -> Result<Option<String>> {
    Ok(app
        .events()?
        .events
        .into_iter()
        .rev()
        .filter(|e| e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id)
        .find(|e| matches!(e.kind.as_str(), "flow_failed" | "run_started"))
        .filter(|e| e.kind == "flow_failed")
        .and_then(|e| e.data["error"].as_str().map(str::to_string)))
}

/// 要告诉下一次执行角色的原因：上一次交的东西哪里不合格。之后又有执行跑完就不再提。
fn rework_reason(app: &AppData, project: &Project, id: &str) -> Result<Option<String>> {
    Ok(app
        .events()?
        .events
        .into_iter()
        .rev()
        .filter(|e| e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id)
        .filter(|e| e.data["not_run"] != true)
        .find(|e| matches!(e.kind.as_str(), "flow_failed" | "run_finished"))
        .filter(|e| e.kind == "flow_failed")
        .and_then(|e| e.data["error"].as_str().map(str::to_string)))
}

/// 执行没跑起来或中途断了（暂停、额度到线、CLI 报错）。和角色交的东西无关，不用告诉角色。
#[derive(Debug)]
struct NotRun(anyhow::Error);

impl std::fmt::Display for NotRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#}", self.0)
    }
}

impl std::error::Error for NotRun {}

/// 从当前状态往下走，直到需要人（待批准）或结束。失败的原因记进事件。
pub async fn advance<A: Approver>(app: &mut AppData, project: &Project, id: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let result = drive(app, project, id, approver, observer).await;
    record(app, project, id, result, observer)
}

/// 按人的意见让架构师或测试修改。批准之前可用。
pub async fn revise<A: Approver>(
    app: &mut AppData,
    project: &Project,
    id: &str,
    role: Role,
    comment: &str,
    approver: &A,
    observer: &dyn Observer,
) -> Result<()> {
    let result = async {
        if role == Role::Developer {
            bail!("批准前只能让架构师或测试修改");
        }
        let (worktree, _) = prepare_worktree(app.root(), &project.path, id).await?;
        let status = Repo::open(&worktree)?.requirement(id)?.status;
        if ![DESIGN, REVIEW, CASES, APPROVAL].contains(&status.as_str()) {
            bail!("现在的状态是“{status}”，批准之后不能在这里修改设计和用例");
        }
        let instruction = format!("需求提出人的意见：\n{comment}\n\n按意见修改你负责的文档，并说明改了什么。不要改状态。");
        let out = step(app, project, id, role, &instruction, "revise", approver, observer).await?;
        ensure_committed(&out, role)?;
        if status == APPROVAL {
            record_changes(project, &worktree, id).await?;
        }
        Ok(())
    }
    .await;
    record(app, project, id, result, observer)
}

/// 批准设计和用例：跑项目自己的检查，记下批准，合进主分支，然后拆任务。
pub async fn approve<A: Approver>(app: &mut AppData, project: &Project, id: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let result = async {
        let (worktree, branch) = prepare_worktree(app.root(), &project.path, id).await?;
        let repo = Repo::open(&worktree)?;
        let requirement = repo.requirement(id)?;
        if requirement.status != APPROVAL {
            bail!("现在的状态是“{}”，不能批准", requirement.status);
        }
        ensure_clean(&worktree).await?;
        let base = git(&project.path, &["branch", "--show-current"]).await?;
        let changed = git(&worktree, &["diff", "--name-only", &format!("{base}...{branch}")]).await?;
        if let Some(other) = changed.lines().find(|p| !p.ends_with(".md")) {
            bail!("批准阶段只应改文档，分支里还有：{other}");
        }
        let verify = tokio::process::Command::new(worktree.join("scripts/verify")).arg(&base).current_dir(&worktree).output().await
            .context("无法运行 scripts/verify")?;
        if !verify.status.success() {
            let text = String::from_utf8_lossy(&verify.stdout).into_owned() + &String::from_utf8_lossy(&verify.stderr);
            let tail: Vec<&str> = text.lines().filter(|l| l.contains('✗')).collect();
            bail!("项目检查没通过，没有批准：\n{}", if tail.is_empty() { text } else { tail.join("\n") });
        }
        let today = std::process::Command::new("date").arg("+%F").output()?;
        let text = std::fs::read_to_string(&requirement.path)?;
        std::fs::write(&requirement.path, with_approval(&text, String::from_utf8_lossy(&today.stdout).trim()))?;
        repo.set_requirement_status(id, SPLIT)?;
        commit_file(&worktree, &requirement.path, &format!("需求 {id}：批准设计和用例")).await?;
        app.append_event("requirement_approved", Some(&project.id), json!({"requirement": id}))?;
        observer.changed();
        drive(app, project, id, approver, observer).await
    }
    .await;
    record(app, project, id, result, observer)
}

async fn drive<A: Approver>(app: &mut AppData, project: &Project, id: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    loop {
        let (worktree, branch) = prepare_worktree(app.root(), &project.path, id).await?;
        let repo = Repo::open(&worktree)?;
        let requirement = repo.requirement(id)?;
        match requirement.status.as_str() {
            DESIGN => {
                let instruction = "整理这个需求：把需求文件里的“目标”“不做”“停止条件”补充清楚，写或修改 docs/技术设计/ 下的设计（按主题分文件），需要时更新技术地图和业务地图。不要写用例和代码，不要拆任务，不要改状态。需求里没说清、你替提出人定下的地方要列出来。";
                let out = step(app, project, id, Role::Architect, instruction, "design", approver, observer).await?;
                ensure_committed(&out, Role::Architect)?;
                ensure_branch_has(project, &branch, "docs/技术设计/", "架构师没有写技术设计", &out).await?;
                set_status(&worktree, id, REVIEW).await?;
            }
            REVIEW => {
                let instruction = "复核这个需求的技术设计：能不能实现、有没有矛盾或遗漏。只看不改。逐条列出问题并说明严重程度；没有问题就直接说没有。";
                let out = step(app, project, id, Role::Developer, instruction, "review", approver, observer).await?;
                ensure_committed(&out, Role::Developer)?;
                app.append_event("review", Some(&project.id), json!({"requirement": id, "text": out.result.text}))?;
                set_status(&worktree, id, CASES).await?;
            }
            CASES => {
                let instruction = format!("按需求和技术设计，在 docs/用例/ 下写或修改集成用例（业务规则），每条的“需求”写 {id}。只写用例文档，这一步不写测试代码。写不出用例的地方说明原因。");
                let out = step(app, project, id, Role::Tester, &instruction, "cases", approver, observer).await?;
                ensure_committed(&out, Role::Tester)?;
                ensure_branch_has(project, &branch, "docs/用例/", "测试没有写用例", &out).await?;
                record_changes(project, &worktree, id).await?;
                set_status(&worktree, id, APPROVAL).await?;
            }
            SPLIT => {
                // 批准的设计和用例先进主分支；上次合并失败时在这里重试
                merge(project, &branch, &format!("合并需求 {id}：设计和用例")).await?;
                if repo.tasks(id)?.is_empty() {
                    let file = requirement.path.file_name().context("需求文件名无效")?.to_string_lossy().into_owned();
                    let instruction = format!("设计和用例已经批准。把需求拆成任务，写到 docs/任务/{file}。格式是：标题行下每个任务一行 `- [ ] {id}-1 标题（C-功能-001、C-功能-002） 依赖：{id}-2`，括号里是这个任务要让哪些用例通过，没有依赖就不写“依赖”；最后加一节 `## 进度`（留空）。每个批准的用例至少被一个任务覆盖。不要改设计和用例。");
                    let out = step(app, project, id, Role::Architect, &instruction, "split", approver, observer).await?;
                    ensure_committed(&out, Role::Architect)?;
                    if repo.tasks(id)?.is_empty() {
                        bail!("架构师没有写出可识别的任务清单。它的回复：{}", out.result.text);
                    }
                }
                let covered: Vec<String> = repo.tasks(id)?.into_iter().flat_map(|t| t.cases).collect();
                if let Some(missing) = requirement.cases.iter().find(|c| !covered.contains(c)) {
                    bail!("任务清单没有覆盖用例 {missing}，请让架构师改任务清单后继续");
                }
                set_status(&worktree, id, READY).await?;
            }
            READY => {
                merge(project, &branch, &format!("合并需求 {id}：任务清单")).await?;
                observer.changed();
                return Ok(());
            }
            _ => return Ok(()),
        }
        observer.changed();
    }
}

#[allow(clippy::too_many_arguments)]
async fn step<A: Approver>(
    app: &mut AppData,
    project: &Project,
    id: &str,
    role: Role,
    instruction: &str,
    purpose: &str,
    approver: &A,
    observer: &dyn Observer,
) -> Result<Outcome> {
    observer.changed();
    // 上一次交的东西不合格时，把原因告诉这次执行的角色
    let instruction = match rework_reason(app, project, id)? {
        Some(why) => format!("{instruction}\n\n上一次停下的原因，请一并处理：\n{why}"),
        None => instruction.to_string(),
    };
    // 复核只看不改
    let mode = if purpose == "review" { Mode::ReadOnly } else { Mode::Normal };
    let request = Request { project, target: id, role, instruction: &instruction, mode, purpose };
    observer.allow_call().map_err(NotRun)?;
    session::run(app, &request, approver, &|event| observer.event(role, event)).await.map_err(|e| NotRun(e).into())
}

pub(crate) fn record(app: &mut AppData, project: &Project, id: &str, result: Result<()>, observer: &dyn Observer) -> Result<()> {
    if let Err(e) = &result {
        app.append_event("flow_failed", Some(&project.id), json!({"requirement": id, "error": format!("{e:#}"), "not_run": e.is::<NotRun>()}))?;
    }
    observer.changed();
    result
}

fn ensure_committed(out: &Outcome, role: Role) -> Result<()> {
    if !out.forbidden.is_empty() {
        bail!("{}改了不该改的文件，没有提交：{}", role.name(), out.forbidden.join("、"));
    }
    if out.result.is_error {
        bail!("{}的会话以错误结束（{}）", role.name(), out.result.subtype);
    }
    Ok(())
}

async fn ensure_branch_has(project: &Project, branch: &str, prefix: &str, problem: &str, out: &Outcome) -> Result<()> {
    let base = git(&project.path, &["branch", "--show-current"]).await?;
    let changed = git(&project.path, &["diff", "--name-only", &format!("{base}...{branch}")]).await?;
    if !changed.lines().any(|p| p.starts_with(prefix)) {
        bail!("{problem}。它的回复：{}", out.result.text);
    }
    Ok(())
}

/// 把这个需求改动了哪些设计、哪些用例写进需求文件头（由系统按分支实际改动记）。
async fn record_changes(project: &Project, worktree: &Path, id: &str) -> Result<()> {
    let base = git(&project.path, &["branch", "--show-current"]).await?;
    let changed = git(worktree, &["diff", "--name-only", "--diff-filter=d", &format!("{base}...HEAD")]).await?;
    let designs: Vec<String> = changed
        .lines()
        .filter_map(|p| p.strip_prefix("docs/技术设计/"))
        .map(|file| format!("[{}](../技术设计/{file})", file.trim_end_matches(".md")))
        .collect();
    let repo = Repo::open(worktree)?;
    let before = Repo::open(&project.path)?.cases()?;
    // 新增或改过的用例
    let cases: Vec<String> = repo.cases()?.into_iter().filter(|c| !before.contains(c)).map(|c| c.id).collect();
    repo.set_requirement_changes(id, &designs, &cases)?;
    let path = repo.requirement(id)?.path;
    commit_file(worktree, &path, &format!("需求 {id}：记下改动的设计和用例")).await
}

pub(crate) async fn set_status(worktree: &Path, id: &str, status: &str) -> Result<()> {
    ensure_clean(worktree).await?;
    let repo = Repo::open(worktree)?;
    repo.set_requirement_status(id, status)?;
    commit_file(worktree, &repo.requirement(id)?.path, &format!("需求 {id}：进入{status}")).await
}

pub(crate) async fn ensure_clean(worktree: &Path) -> Result<()> {
    let dirty = git(worktree, &["status", "--porcelain"]).await?;
    if !dirty.is_empty() {
        bail!("工作区 {} 有未提交的改动：\n{dirty}", worktree.display());
    }
    Ok(())
}

/// 只提交这一个文件；没有变化时什么都不做。
pub(crate) async fn commit_file(dir: &Path, file: &Path, title: &str) -> Result<()> {
    let file = file.to_string_lossy().into_owned();
    if git(dir, &["status", "--porcelain", "--", &file]).await?.is_empty() {
        return Ok(());
    }
    git(dir, &["add", "--", &file]).await?;
    git(dir, &["-c", "user.name=Crewforge", "-c", "user.email=crewforge@crewforge.local", "commit", "-q", "-m", title, "--", &file]).await?;
    Ok(())
}

/// 把需求分支合进项目当前分支（保留历史，之后同一分支还能再合）。分支没有新提交时什么都不做。
pub(crate) async fn merge(project: &Project, branch: &str, title: &str) -> Result<()> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = LOCK.lock().await;
    let repo = &project.path;
    if git(repo, &["rev-list", "--count", &format!("HEAD..{branch}")]).await? == "0" {
        return Ok(());
    }
    if git(repo, &["branch", "--show-current"]).await?.is_empty() {
        bail!("项目仓库处于游离 HEAD，请先切回主分支");
    }
    if !git(repo, &["status", "--porcelain", "--untracked-files=no"]).await?.is_empty() {
        bail!("项目仓库有未提交的改动，请先处理再继续：{}", repo.display());
    }
    let merged = git(repo, &["-c", "user.name=Crewforge", "-c", "user.email=crewforge@crewforge.local", "merge", "-q", "--no-ff", branch, "-m", title]).await;
    if let Err(e) = merged {
        // 冲突时撤销这次合并，主分支保持原样
        let _ = git(repo, &["merge", "--abort"]).await;
        return Err(e.context(format!("把 {branch} 合进主分支失败")));
    }
    // 图跟着文字走：合并后按主分支上的地图重新生成
    for path in crewforge_store::maps::write_svgs(repo).context("合并成功了，但生成地图失败")? {
        commit_file(repo, &repo.join(&path), "按地图生成图").await?;
    }
    Ok(())
}

/// 需求分支的工作区；还没开始时是项目目录本身。
pub(crate) fn current_dir(data_root: &Path, project: &Project, id: &str) -> PathBuf {
    let worktree = WorkspaceManager::new(data_root).worktree_path(&project.path, id);
    if worktree.join(".git").exists() { worktree } else { project.path.clone() }
}

/// 在“状态”行后面记批准日期。
fn with_approval(text: &str, date: &str) -> String {
    let mut out = String::new();
    let mut done = false;
    for line in text.split_inclusive('\n') {
        out.push_str(line);
        if !done && line.starts_with("状态：") {
            if !line.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&format!("批准：{date}\n"));
            done = true;
        }
    }
    out
}

fn summary(r: &Requirement) -> Summary {
    Summary { id: r.id.clone(), name: r.name.clone(), level: r.level.clone(), status: r.status.clone() }
}

fn task_item(t: Task, phase: Option<&str>) -> TaskItem {
    let phase = match (t.state, phase) {
        (TaskState::InProgress, Some("test")) => "写测试",
        (TaskState::InProgress, Some("implement")) => "实现",
        _ => "",
    };
    let blocked = t.blocked.clone().unwrap_or_default();
    let state = match t.state {
        TaskState::Pending => "待开始",
        TaskState::InProgress => "进行中",
        TaskState::Done => "完成",
        TaskState::Blocked => "阻塞",
        TaskState::Cancelled => "取消",
    };
    TaskItem { id: t.id, title: t.title, state: state.into(), cases: t.cases, depends: t.depends, phase: phase.into(), blocked }
}
