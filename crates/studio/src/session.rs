//! 一次执行：在需求自己的工作区和分支上启动 CLI，处理审批，结束后按角色核对改动并提交。
//!
//! 局限：同一需求不要同时跑两个会话（没有加锁）；上下文过大不会自动换会话；
//! 角色限制是事后核对，不能阻止会话在运行中改文件。

use crate::prompt;
use crate::role::{self, Access, Role};
use crate::spent;
use anyhow::{Context, Result, bail};
use crewforge_engine::policy::{Policy, PolicyDecision};
use crewforge_engine::provider::AgentProcess;
use crewforge_engine::provider::claude::{
    AgentEvent, ApprovalRequest, ClaudeProcess, ClaudeSpec, Decision, TurnResult, sandbox_writable_dirs,
};
use crewforge_engine::provider::antigravity::{AntigravityProcess, AntigravitySpec, Debugging};
use crewforge_engine::provider::codex::{CodexProcess, CodexSpec, Totals};
use crewforge_engine::sandbox::{BUILTIN_DOMAINS, PUSH_HOSTS};
use crewforge_engine::provider::copilot::{CopilotProcess, CopilotSpec};
use crewforge_engine::workspace::{WorkspaceManager, git_output};
use crewforge_store::app::{AppData, Project};
use crewforge_store::repo::Repo;
use crewforge_store::settings::{self, Settings};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 正在执行的会话数（整个进程）。
static RUNNING: std::sync::Mutex<u32> = std::sync::Mutex::new(0);
static FREED: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// 一个执行名额；丢弃时归还。
struct Slot;

impl Slot {
    async fn acquire(limit: u32) -> Self {
        loop {
            let freed = FREED.notified();
            {
                let mut running = RUNNING.lock().unwrap();
                if *running < limit.max(1) {
                    *running += 1;
                    return Slot;
                }
            }
            freed.await;
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        *RUNNING.lock().unwrap() -= 1;
        FREED.notify_waiters();
    }
}

/// 暂停、额度到线、引擎停用时不开始新的执行。
fn ensure_may_start(app: &AppData, settings: &Settings, engine: &str) -> Result<()> {
    if settings.paused {
        bail!("已在“设置”里暂停新的执行");
    }
    if settings.disabled_engines.iter().any(|e| e == engine) {
        bail!("执行引擎 {engine} 已停用，到“模型”页激活或给角色换引擎");
    }
    if settings.pause_at_percent == 0 || engine != "claude" {
        return Ok(());
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs() as i64;
    let Some(reading) = app.events()?.events.into_iter().rev().find(|e| e.kind == "rate_limit") else { return Ok(()) };
    // 过了重置时间的读数不算
    let used = [("five_hour", "five_resets_at"), ("seven_day", "seven_resets_at")]
        .iter()
        .filter(|(_, reset)| reading.data[*reset].as_i64().is_some_and(|t| t > now))
        .filter_map(|(window, _)| reading.data[*window].as_f64())
        .fold(0.0, f64::max);
    if used * 100.0 >= f64::from(settings.pause_at_percent) {
        bail!("订阅额度已用 {:.0}%，达到“设置”里的暂停线 {}%", used * 100.0, settings.pause_at_percent);
    }
    Ok(())
}

/// 正在执行的（项目, 需求或对话）和它的停止信号。
static STOPS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<(String, String), std::sync::Arc<tokio::sync::Notify>>>> = std::sync::LazyLock::new(Default::default);

pub(crate) struct Stoppable(String, String);

impl Stoppable {
    pub(crate) fn register(project_id: &str, thread: &str) -> (Self, std::sync::Arc<tokio::sync::Notify>) {
        let signal = std::sync::Arc::new(tokio::sync::Notify::new());
        STOPS.lock().unwrap().insert((project_id.into(), thread.into()), signal.clone());
        (Self(project_id.into(), thread.into()), signal)
    }
}

impl Drop for Stoppable {
    fn drop(&mut self) {
        STOPS.lock().unwrap().remove(&(std::mem::take(&mut self.0), std::mem::take(&mut self.1)));
    }
}

/// 停掉这个需求（或对话）正在进行的执行；没有在执行返回 false。
pub fn stop(project_id: &str, thread: &str) -> bool {
    let signal = STOPS.lock().unwrap().get(&(project_id.to_string(), thread.to_string())).cloned();
    // notify_one 会留一个许可，信号发出时对方还没开始等也不会丢
    signal.map(|s| s.notify_one()).is_some()
}

/// 导入中的项目不能做别的事时的说明。
pub const IMPORTING: &str = "这个项目还在导入，完成后才能提需求、对话或改架构";

/// 角色做完了，但改动提交不进去，多半是仓库自己的提交检查没通过。改动还在工作区里，可以让它接着改。
#[derive(Debug)]
pub struct CommitRefused(pub String);

impl std::fmt::Display for CommitRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CommitRefused {}

pub const STOPPED: &str = "已由你停止";

/// 需要人决定时由宿主实现。
pub trait Approver {
    fn ask(&self, role: Role, request: &ApprovalRequest, reason: &str) -> impl Future<Output = Decision> + Send;
}

/// 这次执行能改什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// 按角色
    Normal,
    /// 只看不改（复核、讨论）：写操作直接拒绝，任何改动都不提交
    ReadOnly,
    /// 搭测试框架：开发这一次可以新增测试文件
    Setup,
    /// 写测试：测试角色可以加让它能编译的空实现，这些改动单独列出
    Stubs,
    /// 对话里的小改动：一个开发会话同时改实现、测试、用例和文档
    Vibe,
    /// 架构会话：架构师只改项目级的架构文档（总体设计、技术地图、现行设计）
    Arch,
    /// 骨架需求：架构师亲自搭工程、配置、脚本和测试门禁（和对话里的开发一样不限文件，总体设计除外）
    Scaffold,
    /// 导入已有项目时起草接入文档：架构师只改那几份文件（见 import/adopt.rs），改动全部列给人看
    Import,
    /// 集成测试（AI 驱动，见 docs/决策记录/集成测试只由AI驱动.md、让AI测试改用auto模式.md）：Claude Code 式权限，不开沙箱，用测试专用的内置浏览器；
    /// 不能改项目里的文件（全部算不能改，跑完由调用方撤销）。`browser`、`phone`：这一批要不要浏览器、虚拟 iPhone
    Test { browser: bool, phone: bool },
    /// 解决合并冲突：工作区停在把主分支并进来的冲突状态。按角色之外，有冲突的文件也能改（包括测试、用例和文档）；
    /// 内容和 git 自动合并的结果一样的文件是并进来的，不算这个角色的改动。见 docs/决策记录/合并冲突交给开发解决.md
    Merge,
}

impl Mode {
    fn access(self, role: Role, path: &str) -> Access {
        let usual = role.access(path);
        let cases_or_bugs = path.starts_with("docs/用例/") || path.starts_with("docs/bug/");
        if self == Mode::Import {
            return if crate::import::DRAFTED.contains(&path) { Access::Allowed } else { Access::Forbidden };
        }
        // 总体设计只有架构会话能改：需求流程和对话都不行
        if path == crewforge_store::maps::OVERALL && self != Mode::Arch {
            return Access::Forbidden;
        }
        match self {
            Mode::Arch => {
                if path.starts_with("docs/技术设计/") || path == "docs/技术地图.md" { Access::Allowed } else { Access::Forbidden }
            }
            Mode::ReadOnly | Mode::Test { .. } | Mode::Import => Access::Forbidden,
            Mode::Vibe | Mode::Scaffold if usual == Access::Forbidden => Access::Allowed,
            Mode::Setup if usual == Access::Forbidden && !cases_or_bugs => Access::Allowed,
            Mode::Stubs if usual == Access::Forbidden && !path.ends_with(".md") => Access::NeedsReview,
            _ => usual,
        }
    }
}

/// 架构会话的执行对象：项目级，有自己的工作区和分支，不属于任何需求；一个项目只有一个会话，一直续用。
pub const ARCH: &str = "arch";

/// 让 AI 测试主分支上的用例用的工作区和分支：每次测试前重置到主分支，测完清掉，不碰人的主目录。
pub const AI_TEST: &str = "aitest";
/// 用例页跑单元测试时，点停止用的编号
pub const UNIT_TEST: &str = "unit-test";
/// 单元测试页单独跑一条、一个文件或模块时，点停止用的编号
pub const UNIT_PICK: &str = "unit-pick";

/// 让 AI 测试的临时目录（临时脚本、截图），按项目分开。
pub fn ai_test_scratch(data_root: &Path, project_id: &str) -> PathBuf {
    data_root.join("ai-test").join(project_id)
}

/// 更新检查脚本用的工作区和分支：不经过模型，由系统把内置的新版换进去，人看过再合并。
pub const UPGRADE: &str = "upgrade";

/// 导入已有项目用的工作区和分支：调查、基线都在里面做，合并前不动主目录（见 import.rs）。
pub const IMPORT: &str = "import";

/// 开发和测试独立核对接入文档用的工作区和分支：先停在起草之前，再换到草稿的版本，核对完就删（见 import/crosscheck.rs）。
pub const IMPORT_CHECK: &str = "importcheck";
/// 核对的第一步：必须开新会话，不带着任何以前的印象。
pub const INDEPENDENT: &str = "import_independent";

/// 整理需求用的只读工作区和分支：每次判断前重置到主分支，架构师在里面只看不改（见 tidy.rs）。
pub const REVIEW: &str = "review";

pub struct Request<'a> {
    pub project: &'a Project,
    /// 需求编号（001）、任务编号（001-2）、对话编号（v1），或 [`ARCH`]
    pub target: &'a str,
    pub role: Role,
    pub instruction: &'a str,
    pub mode: Mode,
    /// 用途：design | review | cases | split | revise | manual，用于用量归类
    pub purpose: &'a str,
}

#[derive(Debug)]
pub struct Outcome {
    pub result: TurnResult,
    pub branch: String,
    pub worktree: PathBuf,
    /// 本次改动的文件（仓库内相对路径）
    pub changed: Vec<String>,
    /// 不该这个角色改的文件；非空时本次没有提交
    pub forbidden: Vec<String>,
    /// 提交了，但要人看的文件
    pub review: Vec<String>,
    pub commit: Option<String>,
    pub resumed: bool,
}

/// 按“模型”页给这个角色配的引擎和模型执行。
pub async fn run<A: Approver>(
    app: &mut AppData,
    request: &Request<'_>,
    approver: &A,
    on_event: &(dyn Fn(&AgentEvent) + Sync),
) -> Result<Outcome> {
    let config = role::load_config(app.root(), request.role)?;
    run_as(app, request, config, approver, on_event).await
}

/// 同 [`run`]，引擎和模型由调用方给（对话里可以单独选）。
pub async fn run_as<A: Approver>(
    app: &mut AppData,
    request: &Request<'_>,
    mut config: role::RoleConfig,
    approver: &A,
    on_event: &(dyn Fn(&AgentEvent) + Sync),
) -> Result<Outcome> {
    let Request { project, target, role, instruction, mode, purpose } = *request;
    let read_only = mode == Mode::ReadOnly;
    let requirement = target.split('-').next().unwrap_or(target);
    // 对话（v1）和架构会话不对应需求文件
    if project.importing && target != IMPORT && target != IMPORT_CHECK {
        bail!("{IMPORTING}");
    }
    let chat = is_chat(target) || target == ARCH || target == AI_TEST || target == REVIEW || target == IMPORT || target == IMPORT_CHECK;
    if !chat && (requirement.is_empty() || !requirement.chars().all(|c| c.is_ascii_digit())) {
        bail!("要执行的对象写需求编号（001）或任务编号（001-2）：{target}");
    }
    ensure_may_start(app, &settings::load(app.root())?, &config.engine)?;
    let limit = settings::load(app.root())?.concurrency;
    let (_stoppable, signal) = Stoppable::register(&project.id, requirement);
    let _slot = tokio::select! {
        biased;
        _ = signal.notified() => bail!("{STOPPED}"),
        slot = Slot::acquire(limit) => slot,
    };
    // 排队可能等了很久：期间点了暂停、额度到了线的，不能再开始
    let settings = settings::load(app.root())?;
    ensure_may_start(app, &settings, &config.engine)?;
    if config.engine == "copilot" && config.program.is_empty() {
        config.program = settings.copilot_program.clone();
    }
    let (worktree, branch) = prepare_worktree(app.root(), &project.path, requirement).await?;

    let repo = Repo::open(&worktree)?;
    let found = if chat {
        None
    } else {
        Some(repo.requirement(requirement).with_context(|| format!("分支 {branch} 里没有需求 {requirement}。需求文件要先提交到项目仓库"))?)
    };
    let task_line = if target == requirement {
        None
    } else {
        let task = repo.tasks(requirement)?.into_iter().find(|t| t.id == target).with_context(|| format!("任务不存在：{target}"))?;
        let cases = if task.cases.is_empty() { String::new() } else { format!("（要让这些用例通过：{}）", task.cases.join("、")) };
        Some(format!("{} {}{cases}", task.id, task.title))
    };

    // 让 AI 测试每次都开新会话：不带着上次测试的记忆，费用也不越滚越多
    // 整理需求也每次开新会话：需求每次都变了，旧的判断只会误导
    let previous = if matches!(mode, Mode::Test { .. }) || target == REVIEW || purpose == INDEPENDENT { None } else { previous_session(app, &project.id, target, role, &config.engine)? };
    // 工作区有没提交的改动时，只允许留下它的那个角色接着处理，避免算到别人头上
    // 解决合并冲突时工作区本来就停在合并中，不算遗留改动
    let merging = if mode == Mode::Merge { Some(merging(&worktree).await?) } else { None };
    let dirty = git(&worktree, &["status", "--porcelain"]).await?;
    if merging.is_none() && !dirty.is_empty() && last_run(app, &project.id, requirement)? != Some((target.to_string(), role.key().to_string())) {
        bail!("上一个角色留下了没提交的改动，这一步换了角色，不能算到它头上，请先处理这些文件：\n{}", crate::flow::changed_names(&dirty));
    }
    // 有遗留改动时，核对范围要包含它们
    let base = git(&worktree, &["rev-parse", "HEAD"]).await?;

    let resumed = previous.is_some();
    let session_id = previous.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    // 每次执行时读，改了下一次就生效
    let read_rules = |key: &str| crewforge_store::settings::rules(app.root(), key);
    let rules = prompt::rules(&read_rules("common")?, &read_rules(role.key())?, worktree.join("agent-playbook/core.md").is_file());
    let message = if resumed {
        // 只有 Claude 每次启动都带系统提示；其他引擎续接时沿用建会话时的，规范要跟着消息给
        match &rules {
            Some(rules) if config.engine != "claude" => format!("{rules}\n\n# 本次指示\n\n{instruction}"),
            _ => instruction.to_string(),
        }
    } else {
        prompt::first_message(&worktree, found.as_ref().map(|r| r.path.as_path()), task_line.as_deref(), instruction)
    };
    let in_chat = prompt::chat_duty(role);
    let duty = match mode {
        Mode::Normal if purpose == "vibe" => in_chat.as_str(),
        Mode::Vibe => prompt::VIBE_DUTY,
        Mode::Arch => prompt::ARCH_DUTY,
        Mode::Scaffold => prompt::SCAFFOLD_DUTY,
        Mode::Import => prompt::IMPORT_DUTY,
        _ => role.duty(),
    };
    // 只有 Claude 能在执行中途提问
    let mut system = prompt::system(role, duty, config.engine == "claude");
    if let Some(rules) = &rules {
        system = format!("{system}\n\n{rules}");
    }
    let mut record = json!({
        "target": target, "requirement": requirement, "role": role.key(), "engine": config.engine,
        "model": config.model, "session_id": session_id, "read_only": read_only, "purpose": purpose,
    });
    app.append_event("run_started", Some(&project.id), merge(&record, json!({"resumed": resumed, "instruction": instruction})))?;

    let started = std::time::Instant::now();
    let log = Log { data_root: app.root().to_path_buf(), project_id: project.id.clone(), thread: requirement.to_string(), role: role.key() };
    log.add("run_start", json!({"target": target, "purpose": purpose, "instruction": instruction, "model": config.model, "engine": config.engine}))?;
    let turn = tokio::select! {
        biased;
        // 放弃正在进行的执行：进程句柄丢掉时会被终止
        _ = signal.notified() => Err(anyhow::anyhow!(STOPPED)),
        turn = execute(app, &log, &project.id, &mut record, &config, role, &worktree, &session_id, resumed, system, &message, mode, &settings, approver, on_event) => turn,
    };
    let result = match turn {
        Ok(result) => result,
        Err(e) => {
            app.append_event("run_failed", Some(&project.id), merge(&record, json!({"error": e.to_string()})))?;
            log.add("run_end", json!({"is_error": true, "error": e.to_string(), "duration_ms": started.elapsed().as_millis() as u64}))?;
            return Err(e);
        }
    };
    log.add("run_end", json!({
        "is_error": result.is_error, "duration_ms": started.elapsed().as_millis() as u64, "cost_usd": result.cost_usd,
        "output_tokens": result.output_tokens, "premium_requests": result.premium_requests,
        // 出错时写上原因，执行记录里直接看得到（如登录失效）
        "error": if result.is_error { Some(result.error_reason()) } else { None },
    }))?;

    // 没提交成的也花了钱，和正常结束的记一样的用量
    let usage = json!({
        "cost_usd": result.cost_usd, "input_tokens": result.input_tokens, "output_tokens": result.output_tokens,
        "cache_read_tokens": result.cache_read_tokens, "cache_creation_tokens": result.cache_creation_tokens,
        "premium_requests": result.premium_requests, "duration_ms": started.elapsed().as_millis() as u64,
        "ttft_ms": result.ttft_ms, "models": result.models, spent::SESSION_TOTAL: result.session_total, "used_model": result.model,
    });
    let refused = |error: &str| merge(&merge(&record, usage.clone()), json!({"error": error}));

    // 成批的缓存文件先单独说清楚：不然会混进“改了不该改的文件”的长列表，或者真的被提交
    if !read_only && !result.is_error {
        let found = crewforge_engine::workspace::bulk(&worktree)?;
        if !found.is_empty() {
            let error = format!("没有提交，写好的内容都留着：{}", crewforge_engine::workspace::describe_bulk(&found));
            app.append_event("run_failed", Some(&project.id), refused(&error))?;
            return Err(CommitRefused(error).into());
        }
    }

    let changed = changed_files(&worktree, &base).await?;
    let mut access = Vec::with_capacity(changed.len());
    for path in &changed {
        let usual = mode.access(role, path);
        let granted = match &merging {
            Some((conflicted, merged)) if usual != Access::Allowed => conflicted.contains(path) || merged.get(path) == current_blob(&worktree, path).await?.as_ref(),
            _ => false,
        };
        access.push(if granted { Access::Allowed } else { usual });
    }
    let pick = |want: Access| changed.iter().zip(&access).filter(|(_, a)| **a == want).map(|(p, _)| p.clone()).collect::<Vec<_>>();
    let (forbidden, review) = (pick(Access::Forbidden), pick(Access::NeedsReview));
    let mut commit = None;
    if !forbidden.is_empty() {
        // 会话自己提交过的话退回到改动状态，文件内容保留
        git(&worktree, &["reset", "-q", &base]).await?;
    } else if !result.is_error {
        let title = format!("{target} {}：{}", role.name(), first_line(instruction));
        let manager = WorkspaceManager::new(app.root());
        match manager.checkpoint(&worktree, role.name(), &title).await {
            Ok(point) => commit = point.map(|p| p.commit),
            Err(e) => {
                app.append_event("run_failed", Some(&project.id), refused(&e.to_string()))?;
                return Err(CommitRefused(format!("改动留在 {}，没有提交：{e:#}", worktree.display())).into());
            }
        }
        // 会话自己提交了全部改动时，这里没有可提交的
        if commit.is_none() && !changed.is_empty() {
            commit = Some(git(&worktree, &["rev-parse", "HEAD"]).await?);
        }
    }
    app.append_event(
        "run_finished",
        Some(&project.id),
        merge(&merge(&record, usage.clone()), json!({
            "is_error": result.is_error, "changed": changed, "forbidden": forbidden, "review": review, "commit": commit, "subtype": result.subtype,
        })),
    )?;
    Ok(Outcome { result, branch, worktree, changed, forbidden, review, commit, resumed })
}

/// 这次执行的记录写到哪。
struct Log {
    data_root: PathBuf,
    project_id: String,
    thread: String,
    role: &'static str,
}

impl Log {
    fn add(&self, kind: &str, data: serde_json::Value) -> Result<()> {
        crate::transcript::append(&self.data_root, &self.project_id, &self.thread, kind, self.role, data)
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute<A: Approver>(
    app: &mut AppData,
    log: &Log,
    project_id: &str,
    record: &mut serde_json::Value,
    config: &role::RoleConfig,
    role: Role,
    worktree: &Path,
    session_id: &str,
    resume: bool,
    system: String,
    message: &str,
    mode: Mode,
    settings: &Settings,
    approver: &A,
    on_event: &(dyn Fn(&AgentEvent) + Sync),
) -> Result<TurnResult> {
    let model = Some(config.model.clone()).filter(|m| !m.is_empty());
    let read_only = mode == Mode::ReadOnly;
    // 集成测试的临时目录：截图、脚本写在这里
    let scratch = matches!(mode, Mode::Test { .. }).then(|| ai_test_scratch(app.root(), project_id));
    if let Some(dir) = &scratch {
        std::fs::create_dir_all(dir)?;
    }
    // 拿着它，凭证在这次执行里一直有效；函数结束时失效
    let debugging = match mode {
        Mode::Test { browser, phone } if browser || phone => Some(test_tools(app, project_id, (browser, phone)).await?),
        _ => debug_tools(app.root(), config, role, mode, worktree).await?,
    };
    let (mut process, policy) = if config.engine == "copilot" {
        let mut spec = CopilotSpec::new(session_id.into(), resume, system, worktree.into());
        if !config.program.is_empty() {
            spec.program = config.program.clone();
        }
        spec.model = model;
        spec.read_only = read_only;
        (AgentProcess::Copilot(CopilotProcess::spawn(&spec, message).await?), Policy::new(worktree))
    } else if config.engine == "codex" {
        let mut spec = CodexSpec::new(session_id.into(), resume, system, worktree.into());
        if !config.program.is_empty() {
            spec.program = config.program.clone();
        }
        spec.model = model;
        spec.read_only = read_only;
        spec.writable = sandbox_writable_dirs(worktree);
        spec.domains = unattended_domains(settings);
        if resume {
            spec.counted = counted_usage(app, session_id)?;
        }
        if let Some(dir) = scratch {
            let schema = dir.join("report-format.json");
            std::fs::write(&schema, crate::ai_test::schema())?;
            spec.schema = Some(schema);
            spec.writable.push(dir);
        }
        spec.debugging = debugging.as_ref().map(|access| (access.url(), access.token().to_string()));
        (AgentProcess::Codex(CodexProcess::spawn(&spec, message).await?), Policy::new(worktree))
    } else if config.engine == "antigravity" {
        let mut spec = AntigravitySpec::new(session_id.into(), resume, system, worktree.into());
        if !config.program.is_empty() {
            spec.program = config.program.clone();
        }
        spec.model = model;
        spec.read_only = read_only;
        spec.writable = sandbox_writable_dirs(worktree);
        spec.domains = unattended_domains(settings);
        spec.debugging = debugging.as_ref().map(|access| Debugging { kind: access.kind(), url: access.url(), token: access.token().to_string() });
        (AgentProcess::Antigravity(AntigravityProcess::spawn(&spec, message).await?), Policy::new(worktree))
    } else {
        let mut spec = ClaudeSpec::new(session_id.into(), resume, system, worktree.into());
        if !config.program.is_empty() {
            spec.program = config.program.clone();
        }
        spec.model = model;
        if resume {
            spec.counted = spent::counted(&app.events()?.events, session_id);
        }
        let policy = if let Some(scratch) = scratch {
            // 集成测试：自动模式，不开沙箱、不问人；网页用测试专用的内置浏览器（docs/决策记录/集成测试改用内置浏览器.md）
            spec.mcp_config = debugging.as_ref().map(|access| access.claude_config());
            spec.schema = Some(crate::ai_test::schema());
            // auto 模式：由 Claude Code 自带的检查判断操作安不安全，大多数命令不再问人（docs/决策记录/让AI测试改用auto模式.md）
            spec.permission_mode = "auto".into();
            Policy::testing(worktree, scratch)
        } else if read_only {
            // 不开沙箱，让每个写操作和命令都经过只读策略
            Policy::read_only(worktree)
        } else {
            spec.sandbox = Some(sandbox_writable_dirs(worktree));
            spec.extra_domains = settings.sandbox_domains.clone();
            spec.mcp_config = debugging.as_ref().map(|access| access.claude_config());
            let policy = Policy::new(worktree).sandboxed();
            if debugging.is_some() { policy.debugging() } else { policy }
        };
        (AgentProcess::Claude(ClaudeProcess::spawn(&spec, message).await?), policy)
    };

    let outcome: Result<TurnResult> = async {
        loop {
            let minutes = u64::from(settings.silence_minutes);
            let next = if minutes == 0 {
                process.next_event().await?
            } else {
                tokio::time::timeout(Duration::from_secs(minutes * 60), process.next_event())
                    .await
                    .map_err(|_| anyhow::anyhow!("连续 {minutes} 分钟没有任何输出，已终止"))??
            };
            let Some(event) = next else {
                let stderr = process.stderr_tail().await;
                bail!("CLI 在返回结果前退出。stderr: {stderr}");
            };
            // 先记下再通知宿主，界面读到时已经在了
            match &event {
                AgentEvent::Text(text) => log.add("text", json!({"text": text}))?,
                AgentEvent::Thinking(text) => log.add("thinking", json!({"text": text}))?,
                AgentEvent::ToolUse { id, name, input } => log.add("tool", json!({"id": id, "name": name, "input": input}))?,
                AgentEvent::ToolResult { id, content, is_error } => log.add("result", json!({"id": id, "content": content, "is_error": is_error}))?,
                _ => {}
            }
            on_event(&event);
            match &event {
                // CLI 确认会话建好了才记下，下次返工续接它
                // Claude 和 Copilot 用我们传进去的会话编号；Codex 和 Antigravity 自己分配，续接时要用它给的
                AgentEvent::Init { session_id } => {
                    if matches!(config.engine.as_str(), "codex" | "antigravity") && !session_id.is_empty() {
                        record["session_id"] = json!(session_id);
                    }
                    app.append_event("session_ready", Some(project_id), record.clone())?
                }
                AgentEvent::Approval(request) => {
                    let (decision, by, reason) = match policy.decide(&request.tool_name, &request.input) {
                        PolicyDecision::Allow(why) => (Decision::Allow, "policy", why.to_string()),
                        PolicyDecision::Deny(why) => (Decision::Deny(why.clone()), "policy", why),
                        PolicyDecision::Ask(why) => (approver.ask(role, request, &why).await, "human", why),
                    };
                    app.append_event("approval", Some(project_id), merge(record, json!({
                        "tool": request.tool_name, "input": request.input, "decided_by": by, "reason": reason,
                        "decision": if decision.is_allow() { "allow" } else { "deny" },
                    })))?;
                    // 策略自动放行的不记，免得淹没其他内容
                    if by == "human" || !decision.is_allow() {
                        // 回答了问题时记下带答案的输入
                        let input = if let Decision::AllowWith(updated) = &decision { updated } else { &request.input };
                        log.add("approval", json!({"tool": request.tool_name, "input": input, "allowed": decision.is_allow(), "by": by}))?;
                    }
                    process.respond(request, &decision).await?;
                }
                AgentEvent::RateLimit { status, five_hour, seven_day, five_resets_at, seven_resets_at } => {
                    app.append_event("rate_limit", Some(project_id), json!({
                        "status": status, "five_hour": five_hour, "seven_day": seven_day,
                        "five_resets_at": five_resets_at, "seven_resets_at": seven_resets_at,
                    }))?;
                }
                AgentEvent::Result(result) => return Ok(result.clone()),
                _ => {}
            }
        }
    }
    .await;
    match outcome {
        Ok(result) => {
            process.finish().await?;
            Ok(result)
        }
        Err(e) => {
            process.kill().await;
            Err(e)
        }
    }
}

/// 集成测试用的浏览器标签页和虚拟 iPhone，只给这一批用得到的。
async fn test_tools(app: &AppData, project_id: &str, uses: (bool, bool)) -> Result<crewforge_engine::debug::Access> {
    let project = app.projects()?.into_iter().find(|p| p.id == project_id).with_context(|| format!("项目不存在：{project_id}"))?;
    let dir = crate::integration::tools(app.root(), &project)?;
    crewforge_engine::debug::host(app.root())?.grant_for(&dir, uses).await
}

/// 开发实现任务、在对话里改东西时，给它本工作区的产品服务和浏览器（docs/design-workspace-debug.md 第 7 节）。
/// Copilot 还没接。项目没写启动命令、人还没确认，或文件写坏了，就没有这些工具，不影响执行。
async fn debug_tools(data_root: &Path, config: &role::RoleConfig, role: Role, mode: Mode, worktree: &Path) -> Result<Option<crewforge_engine::debug::Access>> {
    if config.engine == "copilot" || role != Role::Developer || !matches!(mode, Mode::Normal | Mode::Vibe) {
        return Ok(None);
    }
    let host = crewforge_engine::debug::host(data_root)?;
    if host.ready(worktree).await == (false, false) {
        return Ok(None);
    }
    host.grant(worktree).await.map(Some)
}

/// 可以在终端里接着对话的会话。
#[derive(Debug, Clone, serde::Serialize, PartialEq)]
pub struct ResumeTarget {
    pub role: &'static str,
    pub name: &'static str,
    /// 在哪个工作区里运行（需求号或对话号）
    pub workspace: String,
    pub command: String,
}

/// 这个需求（或对话）里各角色最近一次的 Claude 会话。会话和工作区绑定，工作区不在就没有。
pub fn resumable(app: &AppData, project: &Project, thread: &str) -> Result<Vec<ResumeTarget>> {
    if WorkspaceManager::new(app.root()).worktree_path(&project.path, thread).join(".git").exists() {
        let events = app.events()?.events;
        return Ok(Role::ALL
            .into_iter()
            .filter_map(|role| {
                let found = events.iter().rev().find(|e| {
                    e.kind == "session_ready" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == thread && e.data["role"] == role.key() && e.data["engine"] == "claude"
                })?;
                // 编号会拼进命令行，只接受会话号该有的字符
                let id = found.data["session_id"].as_str().filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))?;
                Some(ResumeTarget { role: role.key(), name: role.name(), workspace: thread.to_string(), command: format!("claude --resume {id}") })
            })
            .collect());
    }
    Ok(Vec::new())
}

/// 对话编号：v 加数字。
pub(crate) fn is_chat(target: &str) -> bool {
    target.strip_prefix('v').is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

/// 需求或对话结束了：停掉它自己的产品服务和浏览器，删掉浏览器数据（docs/design-workspace-debug.md 第 9 节）。
pub(crate) async fn release_debug(data_root: &Path, repo: &Path, target: &str) {
    let worktree = WorkspaceManager::new(data_root).worktree_path(repo, target);
    // 进程一定会停；数据没删干净不影响需求结束，下次启动应用会再删
    let _ = crewforge_engine::debug::release(data_root, &worktree).await;
}

/// 一个需求一个工作区和分支 `req/<编号>`，各角色先后在里面工作。
pub(crate) async fn prepare_worktree(data_root: &Path, repo: &Path, requirement: &str) -> Result<(PathBuf, String)> {
    // 撤掉的需求分支还留着：不能再从它建工作区接着做
    if requirement.chars().all(|c| c.is_ascii_digit())
        && crewforge_store::repo::Repo::open(repo).and_then(|r| r.requirement(requirement)).is_ok_and(|r| r.status == crate::flow::WITHDRAWN)
    {
        bail!("需求 {requirement} 已撤掉，不能再继续");
    }
    let manager = WorkspaceManager::new(data_root);
    let worktree = manager.worktree_path(repo, requirement);
    let branch = match requirement {
        ARCH => ARCH.to_string(),
        UPGRADE => UPGRADE.to_string(),
        AI_TEST => AI_TEST.to_string(),
        REVIEW => REVIEW.to_string(),
        IMPORT => IMPORT.to_string(),
        IMPORT_CHECK => IMPORT_CHECK.to_string(),
        chat if is_chat(chat) => format!("vibe/{}", &chat[1..]),
        number => format!("req/{number}"),
    };
    if worktree.join(".git").exists() {
        let current = git(&worktree, &["branch", "--show-current"]).await?;
        if current != branch {
            bail!("工作区 {} 应在分支 {branch}，现在是 {current}", worktree.display());
        }
        return Ok((worktree, branch));
    }
    std::fs::create_dir_all(worktree.parent().context("无效的工作区路径")?)?;
    git(repo, &["worktree", "prune"]).await?;
    let path = worktree.to_string_lossy().into_owned();
    let exists = git(repo, &["rev-parse", "--verify", "-q", &format!("refs/heads/{branch}")]).await.is_ok();
    if exists {
        git(repo, &["worktree", "add", "-q", &path, &branch]).await?;
    } else {
        git(repo, &["worktree", "add", "-q", "-b", &branch, &path, "HEAD"]).await?;
    }
    Ok((worktree, branch))
}

/// 相对 base 改过的文件，含会话自己提交的、没提交的和新文件。
/// 合并中：有冲突的文件，和 git 自动合并好的文件（暂存区里没冲突的那些）的内容。不在合并中就报错。
/// 自动合并的文件可能两边都改过，内容和哪一边都不一样，所以要和自动合并的结果比，不能和主分支比。
async fn merging(worktree: &Path) -> Result<(Vec<String>, std::collections::HashMap<String, String>)> {
    git(worktree, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).await.context("工作区不在合并中，没有要解决的冲突")?;
    let conflicted = git(worktree, &["diff", "--name-only", "--diff-filter=U"]).await?.lines().map(str::to_string).collect();
    // `git ls-files -s`：模式 对象 阶段\t路径；阶段 0 是没有冲突的
    let merged = git(worktree, &["ls-files", "-s"])
        .await?
        .lines()
        .filter_map(|l| {
            let (meta, path) = l.split_once('\t')?;
            let mut it = meta.split_whitespace();
            let (_, blob, stage) = (it.next()?, it.next()?, it.next()?);
            (stage == "0").then(|| (path.to_string(), blob.to_string()))
        })
        .collect();
    Ok((conflicted, merged))
}

/// 工作区里这个文件的对象；文件不在是 None。
async fn current_blob(worktree: &Path, path: &str) -> Result<Option<String>> {
    if worktree.join(path).is_file() { Ok(Some(git(worktree, &["hash-object", "--", path]).await?)) } else { Ok(None) }
}

async fn changed_files(worktree: &Path, base: &str) -> Result<Vec<String>> {
    let tracked = git(worktree, &["diff", "--name-only", "--no-renames", base]).await?;
    let untracked = git(worktree, &["ls-files", "--others", "--exclude-standard"]).await?;
    let mut files: Vec<String> = tracked.lines().chain(untracked.lines()).filter(|l| !l.is_empty()).map(str::to_string).collect();
    files.sort();
    files.dedup();
    Ok(files)
}

/// 不转义中文路径。
pub(crate) async fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let mut all = vec!["-c", "core.quotepath=false"];
    all.extend_from_slice(args);
    Ok(git_output(dir, &all).await?.trim_end().to_string())
}

/// 同一对象、同一角色、同一引擎上一次建好的会话。
fn previous_session(app: &AppData, project_id: &str, target: &str, role: Role, engine: &str) -> Result<Option<String>> {
    Ok(app
        .events()?
        .events
        .into_iter()
        .rev()
        .filter(|e| e.project_id.as_deref() == Some(project_id))
        // 退回设计后任务清单重写，编号又从 1 开始：同一个编号已经是另一个任务，不能接着旧会话
        .take_while(|e| !(e.kind == "design_reopened" && e.data["requirement"].as_str().is_some_and(|r| target.strip_prefix(r).is_some_and(|rest| rest.starts_with('-')))))
        .filter(|e| e.kind == "session_ready")
        .find(|e| e.data["target"] == target && e.data["role"] == role.key() && e.data["engine"] == engine)
        .and_then(|e| e.data["session_id"].as_str().map(str::to_string)))
}

/// 没有审批拦 `git push` 的引擎能访问的域名：内置名单去掉能推代码的；设置里自己加的照给。
fn unattended_domains(settings: &Settings) -> Vec<String> {
    BUILTIN_DOMAINS.iter().filter(|d| !PUSH_HOSTS.contains(d)).map(|d| d.to_string()).chain(settings.sandbox_domains.iter().cloned()).collect()
}

/// 这个会话之前记过的用量之和（Codex；Claude 的见 `spent`）。
fn counted_usage(app: &AppData, session_id: &str) -> Result<Totals> {
    let mut total = Totals::default();
    for e in app.events()?.events.iter().filter(|e| matches!(e.kind.as_str(), "run_finished" | "run_failed") && e.data["session_id"] == session_id) {
        total.input += e.data["input_tokens"].as_u64().unwrap_or(0);
        total.output += e.data["output_tokens"].as_u64().unwrap_or(0);
        total.cache_read += e.data["cache_read_tokens"].as_u64().unwrap_or(0);
    }
    Ok(total)
}

fn last_run(app: &AppData, project_id: &str, requirement: &str) -> Result<Option<(String, String)>> {
    Ok(app
        .events()?
        .events
        .into_iter()
        .rev()
        .find(|e| e.kind == "run_started" && e.project_id.as_deref() == Some(project_id) && e.data["requirement"] == requirement)
        .and_then(|e| Some((e.data["target"].as_str()?.to_string(), e.data["role"].as_str()?.to_string()))))
}

fn merge(base: &serde_json::Value, extra: serde_json::Value) -> serde_json::Value {
    let mut all = base.clone();
    if let (Some(all), Some(extra)) = (all.as_object_mut(), extra.as_object()) {
        all.extend(extra.clone());
    }
    all
}

fn first_line(text: &str) -> String {
    text.trim().lines().next().unwrap_or("").chars().take(50).collect()
}
