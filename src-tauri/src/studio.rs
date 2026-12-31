//! 新版（文件存储 + 角色会话）的命令：薄封装，业务在 crewforge-studio。
//! 流程在后台执行，进展通过 `studio://changed` 事件通知界面重新读取。

use crewforge_engine::debug;
use crewforge_engine::keep_awake;
use crewforge_engine::provider::claude::{self, AgentEvent, ApprovalRequest, Decision};
use crewforge_engine::provider::antigravity;
use crewforge_engine::provider::claude_models;
use crewforge_engine::provider::codex;
use crewforge_engine::provider::copilot::parse_copilot_models;
use crewforge_engine::sandbox::{self, BUILTIN_DOMAINS};
use crewforge_store::app::{AppData, Basics, Company, Project};
use crewforge_store::settings::{self, Model, Settings};
use crewforge_studio::flow::{self, Observer, Summary, View};
use crewforge_studio::usage::{self, CallRec, Group, UsageFilter, UsageOverview, UsagePage};
use crewforge_studio::session::{AI_TEST, ARCH, IMPORT, IMPORTING, REVIEW, UNIT_PICK};
use crewforge_studio::{ai_test, arch, assess, bugs, cases, docs, files, gates, implement, import, integration, sessions, spent, standards, tidy, transcript, unit, upgrade, vibe};
use crewforge_studio::role::Role;
use crewforge_studio::session::Approver;
use crate::terminal::Terminals;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, State};
use tokio::sync::oneshot;

const ACTIVITY_KEEP: usize = 60;
/// 用例页“运行全部测试”占用“正在执行”时用的需求键
const ALL_CASES: &str = "all-cases";

#[derive(Clone, Serialize)]
pub struct Approval {
    id: String,
    project_id: String,
    requirement: String,
    role: &'static str,
    tool: String,
    input: serde_json::Value,
    reason: String,
    /// 到达的先后：界面按它排，新来的在最后，不会把正要点的那张挤走
    #[serde(skip)]
    order: u64,
}

/// 人对一条审批的回应：允许、拒绝，或回答了提问（工具 AskUserQuestion）。
enum Reply {
    Allow,
    Deny,
    Answers(serde_json::Value),
}

/// 把回应变成给模型的决定。回答提问时把答案放进工具输入的 `answers`（问题文字 → 所选标签，多选用“, ”连起来）。
fn decide(tool: &str, input: &serde_json::Value, reply: Option<Reply>) -> Decision {
    match reply {
        Some(Reply::Allow) => Decision::Allow,
        Some(Reply::Answers(answers)) if tool == "AskUserQuestion" => {
            let mut updated = input.clone();
            if let Some(object) = updated.as_object_mut() {
                object.insert("answers".into(), answers);
            }
            Decision::AllowWith(updated)
        }
        Some(Reply::Answers(_)) => Decision::Allow,
        // 拒绝，或发送端被丢掉（应用在退出）
        Some(Reply::Deny) | None => Decision::Deny(if tool == "AskUserQuestion" { "提出人跳过了这个问题，请按你的判断继续，或在回复里直接写出问题".into() } else { "人类拒绝了该操作".into() }),
    }
}

static ARRIVED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Default)]
struct Shared {
    /// 正在执行的（项目, 需求）
    running: HashSet<(String, String)>,
    activity: HashMap<(String, String), Vec<String>>,
    approvals: HashMap<String, (Approval, oneshot::Sender<Reply>)>,
}

#[derive(Default, Clone)]
pub struct Studio(Arc<Mutex<Shared>>);

#[derive(Clone, Serialize)]
struct Delta {
    project_id: String,
    requirement: String,
    /// text | thinking
    kind: &'static str,
    text: String,
}

struct Host {
    studio: Studio,
    handle: AppHandle,
    project_id: String,
    requirement: String,
}

impl Host {
    fn key(&self) -> (String, String) {
        (self.project_id.clone(), self.requirement.clone())
    }

    fn note(&self, line: String) {
        let mut shared = self.studio.0.lock().unwrap();
        let lines = shared.activity.entry(self.key()).or_default();
        lines.push(line);
        if lines.len() > ACTIVITY_KEEP {
            lines.remove(0);
        }
        drop(shared);
        self.notify();
    }

    fn notify(&self) {
        // 窗口关着时发不出去，下次打开会重新读取
        let _ = self.handle.emit("studio://changed", ());
    }
}

impl Observer for Host {
    fn event(&self, role: Role, event: &AgentEvent) {
        let line = match event {
            // 生成中的片段直接推给界面，不触发整页重读
            AgentEvent::TextDelta(text) | AgentEvent::ThinkingDelta(text) => {
                let kind = if matches!(event, AgentEvent::TextDelta(_)) { "text" } else { "thinking" };
                let _ = self.handle.emit("studio://delta", Delta { project_id: self.project_id.clone(), requirement: self.requirement.clone(), kind, text: text.clone() });
                return;
            }
            // 记录里多了一条
            AgentEvent::ToolResult { .. } | AgentEvent::Thinking(_) => return self.notify(),
            AgentEvent::Text(text) => format!("{}：{}", role.name(), text.chars().take(300).collect::<String>()),
            AgentEvent::ToolUse { name, input, .. } => {
                let target = ["file_path", "command", "pattern"].iter().find_map(|k| input[*k].as_str()).unwrap_or("");
                format!("{} · {name} {}", role.name(), target.chars().take(100).collect::<String>())
            }
            _ => return,
        };
        self.note(line);
    }

    fn changed(&self) {
        self.notify();
    }
}

impl Approver for Host {
    async fn ask(&self, role: Role, request: &ApprovalRequest, reason: &str) -> Decision {
        let (sender, receiver) = oneshot::channel::<Reply>();
        let approval = Approval {
            id: uuid::Uuid::new_v4().to_string(),
            project_id: self.project_id.clone(),
            requirement: self.requirement.clone(),
            role: role.name(),
            tool: request.tool_name.clone(),
            input: request.input.clone(),
            reason: reason.to_string(),
            order: ARRIVED.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        };
        self.studio.0.lock().unwrap().approvals.insert(approval.id.clone(), (approval, sender));
        self.notify();
        decide(&request.tool_name, &request.input, receiver.await.ok())
    }
}

enum Action {
    Advance,
    Revise(Role, String),
    Implement,
    ImplementTask(String),
    Accept,
    Unblock(Role, String),
    TaskSay(String),
    Retest,
    TaskArchResume,
    TaskArchDecline,
    Chat(Role, String),
    ChatAccept,
    ArchSend(String),
    ArchAccept,
    ArchCompact,
    RunAllCases(cases::Scope),
    AiTest(integration::Ask),
    IntegrationDraft { env: String, comment: String },
    IntegrationEnable,
    FixBug(String),
    Reassess,
    Tidy,
    GatesReview,
    UnitDraft(String),
    UnitEnable,
    UnitRun(unit::Pick),
    ImportSurvey(String),
    ImportBaseline,
    ImportAdopt(String),
    ImportAccept,
}

type Result<T> = std::result::Result<T, String>;

fn text(e: anyhow::Error) -> String {
    format!("{e:#}")
}

fn data() -> Result<AppData> {
    AppData::default_root().and_then(AppData::open).map_err(text)
}

fn any_project(app: &AppData, id: &str) -> Result<Project> {
    app.projects().map_err(text)?.into_iter().find(|p| p.id == id).ok_or_else(|| format!("项目不存在：{id}"))
}

/// 能正常使用的项目；导入中的只能走导入的命令。
fn project(app: &AppData, id: &str) -> Result<Project> {
    any_project(app, id).and_then(|p| if p.importing { Err(IMPORTING.into()) } else { Ok(p) })
}

const HELD: &str = "你正在终端里接管这个需求的会话。点终端里的“结束接管”或关掉那个终端后再继续";

/// 终端接管占着这个需求（或对话）。
fn held(handle: &AppHandle, key: &(String, String)) -> bool {
    tauri::Manager::try_state::<Terminals>(handle).is_some_and(|t| t.holds(&key.0, &key.1))
}

/// 在后台跑一段流程；同一需求同时只跑一个。
fn start(handle: AppHandle, studio: Studio, project_id: String, requirement: String, action: Action) -> Result<()> {
    let mut app = data()?;
    let target = if requirement == IMPORT { any_project(&app, &project_id)? } else { project(&app, &project_id)? };
    let key = (project_id.clone(), requirement.clone());
    // 会出错的都放在登记“正在执行”之前：登记之后提前返回，就没有人来取消了
    let keep_awake = settings::load(app.root()).map_err(text)?.keep_awake;
    {
        let mut shared = studio.0.lock().unwrap();
        // 持有“正在执行”的锁时检查占用，和 studio_term_open 的检查互斥
        if held(&handle, &key) {
            return Err(HELD.into());
        }
        if !shared.running.insert(key.clone()) {
            return Err("正在执行中，等它结束".into());
        }
    }
    let host = Host { studio, handle, project_id, requirement };
    host.notify();
    keep_awake::set_enabled(keep_awake);
    tauri::async_runtime::spawn(async move {
        // 执行期间不让 Mac 空闲睡眠（设置里可关）
        let _awake = keep_awake::hold();
        let id = host.requirement.clone();
        let result = match action {
            Action::Advance => flow::advance(&mut app, &target, &id, &host, &host).await,
            Action::Revise(role, comment) => flow::revise(&mut app, &target, &id, role, &comment, &host, &host).await,
            Action::Implement => implement::run(&mut app, &target, &id, &host, &host).await,
            Action::ImplementTask(task) => implement::run_task(&mut app, &target, &id, &task, &host, &host).await,
            Action::Accept => implement::accept(&mut app, &target, &id, &host, &host).await,
            Action::Unblock(role, comment) => implement::unblock(&mut app, &target, &id, role, &comment, &host, &host).await,
            Action::TaskSay(message) => implement::say(&mut app, &target, &id, &message, &host, &host).await,
            Action::Retest => implement::retest(&mut app, &target, &id, &host, &host).await,
            Action::TaskArchResume => implement::resume_task_after_arch(&mut app, &target, &id, &host, &host).await,
            Action::TaskArchDecline => implement::decline_task_arch(&mut app, &target, &id, &host, &host).await,
            Action::Chat(role, message) => vibe::send(&mut app, &target, &id, role, &message, &host, &host).await,
            Action::ChatAccept => vibe::accept(&mut app, &target, &id, &host).await,
            Action::ArchSend(message) => arch::send(&mut app, &target, &message, &host, &host).await,
            Action::ArchAccept => arch::accept(&mut app, &target, &host).await,
            Action::ArchCompact => arch::compact(&mut app, &target, &host, &host).await,
            Action::RunAllCases(scope) => cases::run(&mut app, &target, &scope, &host).await,
            Action::AiTest(ask) => ai_test::run(&mut app, &target, &ask, &host, &host).await,
            Action::IntegrationDraft { env, comment } => integration::draft(&mut app, &target, &env, &comment, &host, &host).await,
            Action::IntegrationEnable => integration::enable(&mut app, &target, &host).await,
            Action::FixBug(bug) => vibe::fix_bug(&mut app, &target, &id, &bug, &host, &host).await,
            Action::Reassess => assess::rerun(&mut app, &target, &id, &host, &host).await,
            Action::Tidy => tidy::run(&mut app, &target, &host, &host).await,
            Action::GatesReview => gates::run(&mut app, &target, &host, &host).await,
            Action::UnitDraft(comment) => unit::draft(&mut app, &target, &comment, &host, &host).await,
            Action::UnitEnable => unit::enable(&mut app, &target, &host).await,
            Action::UnitRun(pick) => unit::run(&mut app, &target, &pick, &host).await,
            Action::ImportSurvey(comment) => import::survey(&mut app, &target, &comment, &host, &host).await,
            Action::ImportBaseline => import::baseline(&mut app, &target, &host).await,
            Action::ImportAdopt(comment) => import::adopt(&mut app, &target, &comment, &host, &host).await,
            Action::ImportAccept => import::accept(&mut app, &target, &host).await,
        };
        // 失败原因已经记进事件，页面从那里读；这里只补一行动态
        let tidy = matches!(&result, Err(e) if e.downcast_ref::<flow::StructureProblems>().is_some_and(|p| p.in_other_requirements(&id)));
        if let Err(e) = result {
            host.note(format!("停下了：{e:#}"));
        }
        host.finish(&key);
        // 文档检查被别的需求文件挡住：多半是那些需求建错了，自动让架构师整理，需求页随后显示建议
        if tidy {
            tidy_after_new(host.handle.clone(), host.studio.clone(), host.project_id.clone());
        }
    });
    Ok(())
}

impl Host {
    /// 这次执行结束：腾出“正在执行”，丢掉没人回应的审批。
    fn finish(&self, key: &(String, String)) {
        let mut shared = self.studio.0.lock().unwrap();
        shared.running.remove(key);
        shared.approvals.retain(|_, (a, _)| (a.project_id.clone(), a.requirement.clone()) != *key);
        drop(shared);
        self.notify();
    }
}

#[derive(Serialize)]
pub struct Overview {
    companies: Vec<Company>,
    projects: Vec<Project>,
    approvals: Vec<Approval>,
    /// 正在执行的 [项目, 需求]
    running: Vec<(String, String)>,
    attention: Vec<Attention>,
    quota: Option<Quota>,
}

#[derive(Serialize)]
pub struct Detail {
    view: View,
    /// 需求页里各篇文档的导图，按路径
    maps: std::collections::BTreeMap<String, docs::Node>,
    running: bool,
    activity: Vec<String>,
    /// 最近一次整理需求时架构师对这个需求的建议（撤掉 / 保留 / 要你定）；没整理过或没给结论是 None
    tidy: Option<tidy::Item>,
    /// 架构师正在整理需求
    tidying: bool,
}

// 用量页沿用原来的命令名和汇总逻辑，数据换成新流程的记录
fn usage_records(since: Option<i64>, until: Option<i64>) -> Result<Vec<CallRec>> {
    let app = data()?;
    let events = app.events().map_err(text)?.events;
    Ok(usage::records_from_files(&events, &app.projects().map_err(text)?, since, until))
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[tauri::command]
pub async fn usage_overview(filter: UsageFilter, tz_offset_minutes: i64) -> Result<UsageOverview> {
    let now = now_ms();
    let all = usage_records(filter.since, filter.until)?;
    let heat = usage_records(Some(now - 371 * 86_400_000), None)?;
    Ok(usage::overview_of(all, heat, &filter, tz_offset_minutes, now))
}

#[tauri::command]
pub async fn usage_stats(filter: UsageFilter, dim: String) -> Result<Vec<Group>> {
    usage::stats_of(usage_records(filter.since, filter.until)?, &filter, &dim).map_err(text)
}

#[tauri::command]
pub async fn usage_calls(filter: UsageFilter, page: usize, page_size: usize) -> Result<UsagePage> {
    Ok(usage::calls_of(usage_records(filter.since, filter.until)?, &filter, page, page_size))
}

/// 要人处理的事：等你点继续的需求和停下的流程（审批请求另外给）。
#[derive(Serialize)]
pub struct Attention {
    project_id: String,
    requirement: String,
    name: String,
    /// approval | review | stopped | chat
    kind: &'static str,
}

#[derive(Serialize)]
pub struct Quota {
    status: String,
    five_hour: Option<f64>,
    seven_day: Option<f64>,
    at: i64,
}

fn attention(app: &AppData, projects: &[Project], running: &HashSet<(String, String)>) -> Vec<Attention> {
    let mut out = Vec::new();
    for p in projects {
        if p.importing {
            if !running.contains(&(p.id.clone(), IMPORT.to_string()))
                && let Ok(Some(state)) = app.import_state::<import::State>(&p.id)
            {
                let kind = if state.error.is_empty() { "import" } else { "stopped" };
                out.push(Attention { project_id: p.id.clone(), requirement: IMPORT.into(), name: "导入".into(), kind });
            }
            continue;
        }
        for c in vibe::list(app, p).unwrap_or_default() {
            let waits = c.status == vibe::REVIEW || c.status == vibe::ESCALATE || !c.error.is_empty();
            if waits && !c.closed && !c.archived && !running.contains(&(p.id.clone(), c.id.clone())) {
                out.push(Attention { project_id: p.id.clone(), requirement: c.id, name: c.title, kind: "chat" });
            }
        }
        // 项目目录被移走等情况不该让整个界面打不开，打开该项目时会看到具体错误
        let Ok(list) = flow::list(app.root(), p) else { continue };
        for r in list {
            if running.contains(&(p.id.clone(), r.id.clone())) || flow::finished(&r.status) {
                continue;
            }
            let kind = match r.status.as_str() {
                flow::MERGE_REVIEW => "review",
                // 每一步做完都停下等人点“继续”
                flow::CASES | flow::SPLIT | flow::CHECK | flow::READY | flow::BUILDING | flow::TEST => "next",
                flow::CHECK_ISSUES => "check",
                flow::CONFIRM_DECISIONS => "decide",
                flow::CONFIRM_SPLIT => "split",
                flow::CONFIRM_PREREQ => "prereq",
                // 前置都完成了才轮到人点“继续”；还在等的不用人处理
                flow::WAITING => {
                    let Ok(requirement) = crewforge_store::repo::Repo::open(flow::current_dir(app.root(), p, &r.id)).and_then(|repo| repo.requirement(&r.id)) else { continue };
                    if !flow::unmet(&p.path, &requirement).unwrap_or_default().is_empty() {
                        continue;
                    }
                    "next"
                }
                flow::CONFIRM_ARCH => "arch",
                _ => "stopped",
            };
            out.push(Attention { project_id: p.id.clone(), requirement: r.id, name: r.name, kind });
        }
    }
    out
}

/// 最近一次 CLI 报告的订阅额度。
fn quota(app: &AppData) -> Option<Quota> {
    let event = app.events().ok()?.events.into_iter().rev().find(|e| e.kind == "rate_limit")?;
    Some(Quota {
        status: event.data["status"].as_str().unwrap_or_default().into(),
        five_hour: event.data["five_hour"].as_f64(),
        seven_day: event.data["seven_day"].as_f64(),
        at: event.at,
    })
}

#[tauri::command]
pub async fn studio_overview(studio: State<'_, Studio>) -> Result<Overview> {
    let app = data()?;
    let (approvals, running) = {
        let shared = studio.0.lock().unwrap();
        let mut approvals: Vec<Approval> = shared.approvals.values().map(|(a, _)| a.clone()).collect();
        approvals.sort_by_key(|a| a.order);
        (approvals, shared.running.clone())
    };
    let projects = app.projects().map_err(text)?;
    Ok(Overview {
        companies: app.companies().map_err(text)?,
        attention: attention(&app, &projects, &running),
        quota: quota(&app),
        projects,
        approvals,
        running: running.into_iter().collect(),
    })
}

#[tauri::command]
pub async fn studio_create_company(name: String, description: String) -> Result<Company> {
    data()?.create_company(&name, &description).map_err(text)
}

#[tauri::command]
pub async fn studio_standards(company_id: String) -> Result<String> {
    data()?.standards(&company_id).map_err(text)
}

#[tauri::command]
pub async fn studio_set_standards(company_id: String, content: String) -> Result<()> {
    data()?.set_standards(&company_id, &content).map_err(text)
}

#[tauri::command]
pub async fn studio_create_project(company_id: String, name: String, description: String, scope: Option<String>, path: String) -> Result<Project> {
    data()?.create_project_with_scope(&company_id, &name, &description, scope.as_deref().unwrap_or(""), &PathBuf::from(path)).map_err(text)
}

/// 看一个已有的目录能不能进 Crewforge（只看不写）。
#[tauri::command]
pub async fn studio_preflight_project(path: String) -> Result<import::Preflight> {
    import::preflight(&data()?, &PathBuf::from(path)).await.map_err(text)
}

/// 把已经是 Crewforge 项目的目录登记回来，不写它的仓库。
#[tauri::command]
pub async fn studio_reconnect_project(company_id: String, name: String, description: String, scope: String, path: String) -> Result<Project> {
    let basics = Basics { name: &name, description: &description, scope: &scope };
    import::reconnect(&mut data()?, &company_id, basics, &PathBuf::from(path)).await.map_err(text)
}

// ---- 导入普通仓库 ----

/// 登记为导入中，并马上开始只读调查。
#[tauri::command]
pub async fn studio_import_start(handle: AppHandle, studio: State<'_, Studio>, company_id: String, name: String, description: String, scope: String, path: String) -> Result<Project> {
    let basics = Basics { name: &name, description: &description, scope: &scope };
    let project = import::start(&mut data()?, &company_id, basics, &PathBuf::from(path)).await.map_err(text)?;
    start(handle, studio.inner().clone(), project.id.clone(), IMPORT.to_string(), Action::ImportSurvey(String::new()))?;
    Ok(project)
}

#[derive(Serialize)]
pub struct ImportDetail {
    view: import::View,
    running: bool,
    entries: Vec<transcript::Entry>,
}

#[tauri::command]
pub async fn studio_import(studio: State<'_, Studio>, project_id: String) -> Result<ImportDetail> {
    let app = data()?;
    let view = import::view(&app, &any_project(&app, &project_id)?).await.map_err(text)?;
    // 架构师和核对的角色分开记，按时间合在一起看
    let mut entries = spent::transcript(&app, &project_id, IMPORT, 400).map_err(text)?;
    entries.extend(spent::transcript(&app, &project_id, crewforge_studio::session::IMPORT_CHECK, 400).map_err(text)?);
    entries.sort_by_key(|e| e.at);
    let running = studio.0.lock().unwrap().running.contains(&(project_id, IMPORT.to_string()));
    Ok(ImportDetail { view, running, entries })
}

/// 导入完成后回看当时的报告、基线和核对记录；不是导入进来的返回空。
#[tauri::command]
pub async fn studio_import_history(project_id: String) -> Result<Option<import::View>> {
    let app = data()?;
    import::history(&app, &project(&app, &project_id)?).map_err(text)
}

/// 重新调查；`comment` 是看过上一份报告后的意见。
#[tauri::command]
pub async fn studio_import_survey(handle: AppHandle, studio: State<'_, Studio>, project_id: String, comment: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, IMPORT.to_string(), Action::ImportSurvey(comment))
}

/// 确认结论和命令，然后跑基线。
#[tauri::command]
pub async fn studio_import_confirm(handle: AppHandle, studio: State<'_, Studio>, project_id: String, confirmation: import::Confirmation) -> Result<()> {
    if studio.0.lock().unwrap().running.contains(&(project_id.clone(), IMPORT.to_string())) {
        return Err("正在执行中，等它结束".into());
    }
    let mut app = data()?;
    let target = any_project(&app, &project_id)?;
    import::confirm(&mut app, &target, confirmation).map_err(text)?;
    start(handle, studio.inner().clone(), project_id, IMPORT.to_string(), Action::ImportBaseline)
}

/// 接入仓库：放检查脚本、起草文档、检查，通过后停下等人看差异。`comment` 是看过差异或停下后的意见。
#[tauri::command]
pub async fn studio_import_adopt(handle: AppHandle, studio: State<'_, Studio>, project_id: String, comment: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, IMPORT.to_string(), Action::ImportAdopt(comment))
}

/// 看过差异后同意，合进主分支。
#[tauri::command]
pub async fn studio_import_accept(handle: AppHandle, studio: State<'_, Studio>, project_id: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, IMPORT.to_string(), Action::ImportAccept)
}

/// 基线停下后按确认过的命令再跑一次。
#[tauri::command]
pub async fn studio_import_baseline(handle: AppHandle, studio: State<'_, Studio>, project_id: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, IMPORT.to_string(), Action::ImportBaseline)
}

/// 改公司的名称和简介（Crewforge 的基础资料）。
#[tauri::command]
pub async fn studio_update_company(id: String, name: String, description: String) -> Result<Company> {
    data()?.update_company(&id, &name, &description).map_err(text)
}

/// 删公司：名下还有项目时拒绝。
#[tauri::command]
pub async fn studio_delete_company(id: String) -> Result<()> {
    data()?.delete_company(&id).map_err(text)
}

/// 改项目的基础资料：名称、简介、边界、所属公司（只改 Crewforge 的数据，不动项目仓库）。
#[tauri::command]
pub async fn studio_update_project(id: String, name: String, description: String, scope: String, company_id: String) -> Result<Project> {
    data()?.update_project(&id, &name, &description, &scope, &company_id).map_err(text)
}

/// 从 Crewforge 移除项目：清掉 Crewforge 建的工作区，删登记；项目仓库不动。有东西在执行或终端接管时拒绝。
#[tauri::command]
pub async fn studio_delete_project(handle: AppHandle, studio: State<'_, Studio>, id: String) -> Result<()> {
    if let Some((_, what)) = studio.0.lock().unwrap().running.iter().find(|(p, _)| p == &id) {
        return Err(format!("这个项目还有在执行的（{what}），先停下再删"));
    }
    if tauri::Manager::try_state::<Terminals>(&handle).is_some_and(|t| t.holds_project(&id)) {
        return Err("这个项目有终端在接管会话，先结束接管再删".into());
    }
    let mut app = data()?;
    crewforge_studio::manage::delete_project(&mut app, &id).await.map_err(text)?;
    let _ = handle.emit("studio://changed", ());
    Ok(())
}

#[tauri::command]
pub async fn studio_requirements(project_id: String) -> Result<Vec<Summary>> {
    let app = data()?;
    flow::list(app.root(), &project(&app, &project_id)?).map_err(text)
}

#[tauri::command]
pub async fn studio_requirement(studio: State<'_, Studio>, project_id: String, requirement: String) -> Result<Detail> {
    let app = data()?;
    let target = project(&app, &project_id)?;
    let mut view = flow::view(&app, &target, &requirement).map_err(text)?;
    if view.summary.status == flow::MERGE_REVIEW {
        view.diff = implement::diff(&app, &target, &requirement).await.map_err(text)?;
    }
    let maps = std::iter::once(&view.requirement).chain(&view.designs).chain(&view.cases).map(|d| (d.path.clone(), docs::doc_map(&d.path, &d.content))).collect();
    let tidy = tidy::latest(&app, &target).map_err(text)?.items.into_iter().find(|i| i.id == requirement);
    let shared = studio.0.lock().unwrap();
    let tidying = shared.running.contains(&(project_id.clone(), REVIEW.to_string()));
    let key = (project_id, requirement);
    Ok(Detail { view, maps, running: shared.running.contains(&key), activity: shared.activity.get(&key).cloned().unwrap_or_default(), tidy, tidying })
}

/// 建需求并立刻开始走流程。
#[tauri::command]
pub async fn studio_create_requirement(
    handle: AppHandle,
    studio: State<'_, Studio>,
    project_id: String,
    name: String,
    level: String,
    goal: String,
) -> Result<Summary> {
    let target = project(&data()?, &project_id)?;
    let summary = flow::create_requirement(&target, &name, &level, &goal).await.map_err(text)?;
    start(handle, studio.inner().clone(), project_id, summary.id.clone(), Action::Advance)?;
    Ok(summary)
}

#[tauri::command]
pub async fn studio_advance(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, requirement, Action::Advance)
}

/// 需求要先改架构：人去架构会话处理过了，继续写设计。
#[tauri::command]
pub async fn studio_arch_resume(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String) -> Result<()> {
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    flow::resume_after_arch(&mut app, &target, &requirement).await.map_err(text)?;
    start(handle, studio.inner().clone(), project_id, requirement, Action::Advance)
}

/// 需求要先改架构：人决定不改，按现有的总体设计写。
#[tauri::command]
pub async fn studio_arch_decline(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String) -> Result<()> {
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    flow::decline_arch(&mut app, &target, &requirement).await.map_err(text)?;
    start(handle, studio.inner().clone(), project_id, requirement, Action::Advance)
}

/// 测试或开发提出要改架构后，重做架构师的评估（上次没做成，或想再看一次）。
#[tauri::command]
pub async fn studio_arch_reassess(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, requirement, Action::Reassess)
}

/// 实施中人选了改设计（按架构师的评估，或旧版架构师说不改架构就得改设计）：退回设计，接着让架构师改设计。
#[tauri::command]
pub async fn studio_reopen_design(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String) -> Result<()> {
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    flow::reopen_design(&mut app, &target, &requirement).await.map_err(text)?;
    start(handle, studio.inner().clone(), project_id, requirement, Action::Advance)
}

/// 提出人改需求：任务已经拆了也能改，退回设计接着走。
#[tauri::command]
pub async fn studio_change_requirement(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String, change: String) -> Result<()> {
    let key = (project_id.clone(), requirement.clone());
    if studio.0.lock().unwrap().running.contains(&key) {
        return Err("正在执行中，先停下或等它结束".into());
    }
    if held(&handle, &key) {
        return Err(HELD.into());
    }
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    flow::change_requirement(&mut app, &target, &requirement, &change).await.map_err(text)?;
    start(handle, studio.inner().clone(), project_id, requirement, Action::Advance)
}

/// 按总体设计建骨架需求（架构师做需求和任务），建完就开始写设计。只能从“总体设计”里建。
#[tauri::command]
pub async fn studio_create_scaffold(handle: AppHandle, studio: State<'_, Studio>, project_id: String) -> Result<Summary> {
    let target = project(&data()?, &project_id)?;
    let summary = flow::create_scaffold(&target).await.map_err(text)?;
    start(handle, studio.inner().clone(), project_id, summary.id.clone(), Action::Advance)?;
    Ok(summary)
}

/// 按建议拆需求，接着做第一个新需求。
#[tauri::command]
pub async fn studio_confirm_split(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String, proposals: Option<Vec<flow::Proposal>>) -> Result<Summary> {
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    let first = flow::confirm_split(&mut app, &target, &requirement, proposals).await.map_err(text)?.swap_remove(0);
    start(handle.clone(), studio.inner().clone(), project_id.clone(), first.id.clone(), Action::Advance)?;
    tidy_after_new(handle, studio.inner().clone(), project_id);
    Ok(first)
}

/// 提出人在卡片上逐条定完，写进设计，带着决定接着做下一步。
#[tauri::command]
pub async fn studio_decide(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String, answers: std::collections::BTreeMap<String, crewforge_studio::decisions::Answer>, defaults: String) -> Result<()> {
    let key = (project_id.clone(), requirement.clone());
    if studio.0.lock().unwrap().running.contains(&key) {
        return Err("这个需求正在执行，等它结束再定".into());
    }
    if held(&handle, &key) {
        return Err(HELD.into());
    }
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    flow::decide(&mut app, &target, &requirement, &answers, &defaults).await.map_err(text)?;
    start(handle, studio.inner().clone(), project_id, requirement, Action::Advance)
}

/// 按建议补前置需求：建出它们，原需求等着；接着做第一个前置需求。
#[tauri::command]
pub async fn studio_confirm_prereq(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String, proposals: Option<Vec<flow::Proposal>>) -> Result<Summary> {
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    let made = flow::confirm_prereq(&mut app, &target, &requirement, proposals).await.map_err(text)?;
    // 只依赖已有的需求时不新建：停在原需求（等前置），没有新需求要开始，也不用整理
    let Some(first) = made.first().cloned() else {
        let _ = handle.emit("studio://changed", ());
        return flow::list(app.root(), &target).map_err(text)?.into_iter().find(|s| s.id == requirement).ok_or_else(|| format!("需求不存在：{requirement}"));
    };
    start(handle.clone(), studio.inner().clone(), project_id.clone(), first.id.clone(), Action::Advance)?;
    tidy_after_new(handle, studio.inner().clone(), project_id);
    Ok(first)
}

#[tauri::command]
pub async fn studio_decline_prereq(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String) -> Result<()> {
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    flow::decline_prereq(&mut app, &target, &requirement).await.map_err(text)?;
    start(handle, studio.inner().clone(), project_id, requirement, Action::Advance)
}

/// 撤掉需求页卡片里架构师建议撤掉（或要你定）的需求，原因写架构师的理由；没有建议的不能撤。正在执行或终端接管时不能撤。
#[tauri::command]
pub async fn studio_withdraw(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String) -> Result<Vec<String>> {
    let key = (project_id.clone(), requirement.clone());
    if studio.0.lock().unwrap().running.contains(&key) {
        return Err("这个需求正在执行，先停下再撤掉".into());
    }
    if held(&handle, &key) {
        return Err(HELD.into());
    }
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    let result = tidy::apply(&mut app, &target, std::slice::from_ref(&requirement)).await.map_err(text);
    let _ = handle.emit("studio://changed", ());
    result
}

/// 丢弃需求工作区里没提交的改动、中止合并到一半的状态（执行中断后留下的，之前只能去终端处理）。正在执行或终端接管时不能丢。
#[tauri::command]
pub async fn studio_discard_leftover(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String) -> Result<Vec<String>> {
    let key = (project_id.clone(), requirement.clone());
    if studio.0.lock().unwrap().running.contains(&key) {
        return Err("这个需求正在执行，先停下再丢弃改动".into());
    }
    if held(&handle, &key) {
        return Err(HELD.into());
    }
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    let result = flow::discard_leftover(&mut app, &target, &requirement).await.map_err(text);
    let _ = handle.emit("studio://changed", ());
    result
}

/// 只清掉需求或对话工作区里成批的缓存目录，写好的内容留着。正在执行或终端接管时不能清。
#[tauri::command]
pub async fn studio_clear_caches(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String, dirs: Vec<String>) -> Result<()> {
    let key = (project_id.clone(), requirement.clone());
    if studio.0.lock().unwrap().running.contains(&key) {
        return Err("正在执行，先停下再清".into());
    }
    if held(&handle, &key) {
        return Err(HELD.into());
    }
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    let result = flow::clear_caches(&mut app, &target, &requirement, &dirs).await.map(|_| ()).map_err(text);
    let _ = handle.emit("studio://changed", ());
    result
}

/// 自动让架构师整理一次需求（拆分、补前置建出新需求后；文档检查被别的需求文件挡住时）：建错的需求在需求页标出来，由人确认撤不撤。
/// 已经在整理（或终端接管）时不再开一次；整理失败只记在整理页，不影响流程。
fn tidy_after_new(handle: AppHandle, studio: Studio, project_id: String) {
    let _ = start(handle, studio, project_id, REVIEW.to_string(), Action::Tidy);
}

/// 整理需求：让架构师判断每个没结束的需求该撤掉、保留还是要人定（只看不改）。
#[tauri::command]
pub async fn studio_tidy(handle: AppHandle, studio: State<'_, Studio>, project_id: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, REVIEW.to_string(), Action::Tidy)
}

#[derive(Serialize)]
pub struct TidyView {
    review: tidy::Review,
    running: bool,
    activity: Vec<String>,
}

#[tauri::command]
pub async fn studio_tidy_view(studio: State<'_, Studio>, project_id: String) -> Result<TidyView> {
    let app = data()?;
    let review = tidy::latest(&app, &project(&app, &project_id)?).map_err(text)?;
    let key = (project_id, REVIEW.to_string());
    let shared = studio.0.lock().unwrap();
    Ok(TidyView { review, running: shared.running.contains(&key), activity: shared.activity.get(&key).cloned().unwrap_or_default() })
}

/// 把挡住检查的别的需求文档里、主分支上还没有的用例编号去掉“C-”前缀（在主分支上改并提交）。返回改了的需求。
#[tauri::command]
pub async fn studio_fix_case_refs(handle: AppHandle, project_id: String, requirement: String, ids: Vec<String>) -> Result<Vec<String>> {
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    let result = flow::fix_case_refs(&mut app, &target, &requirement, &ids).await.map_err(text);
    let _ = handle.emit("studio://changed", ());
    result
}

/// 人看了建议决定保留这个需求，这次整理里不再问。
#[tauri::command]
pub async fn studio_tidy_keep(handle: AppHandle, project_id: String, requirement: String) -> Result<()> {
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    tidy::keep(&mut app, &target, &requirement).map_err(text)?;
    let _ = handle.emit("studio://changed", ());
    Ok(())
}

/// 撤掉整理建议里人勾选的需求。正在执行的不能撤。
#[tauri::command]
pub async fn studio_tidy_apply(handle: AppHandle, studio: State<'_, Studio>, project_id: String, ids: Vec<String>) -> Result<Vec<String>> {
    {
        let shared = studio.0.lock().unwrap();
        if let Some(id) = ids.iter().find(|id| shared.running.contains(&(project_id.clone(), (*id).clone()))) {
            return Err(format!("需求 {id} 正在执行，先停下再撤掉"));
        }
    }
    if let Some(id) = ids.iter().find(|id| held(&handle, &(project_id.clone(), (*id).clone()))) {
        return Err(format!("需求 {id}：{HELD}"));
    }
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    let result = tidy::apply(&mut app, &target, &ids).await.map_err(text);
    let _ = handle.emit("studio://changed", ());
    result
}

/// 集成测试：把选中的用例交给测试角色，由 AI 驱动逐条测，和用例不一致的提 bug。给了 case 测这一条，给了 requirement 测这个需求的，都不给测全部。
/// 和单元测试共用一个“正在执行”（同一项目同时只跑一个）。
#[tauri::command]
pub async fn studio_ai_test(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: Option<String>, case: Option<String>, left: bool, first: bool, env: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, ALL_CASES.to_string(), Action::AiTest(integration::Ask { scope: scope_of(requirement, case), left, first, env }))
}

/// 开测前给人确认的：会测哪几批、哪些测不了和原因、要先登录什么。只运行清单里的检查，不调用模型。
#[tauri::command]
pub async fn studio_ai_preview(project_id: String, requirement: Option<String>, case: Option<String>, left: bool, env: String) -> Result<integration::Preview> {
    let app = data()?;
    let ask = integration::Ask { scope: scope_of(requirement, case), left, first: false, env };
    integration::preview(&app, &project(&app, &project_id)?, &ask).await.map_err(text)
}

/// 人看过了，这条集成用例算通过。
#[tauri::command]
pub async fn studio_case_accept(handle: AppHandle, project_id: String, case: String, env: String) -> Result<()> {
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    ai_test::accept(&mut app, &target, &env, &case).map_err(text)?;
    let _ = handle.emit("studio://changed", ());
    Ok(())
}

/// 让架构师和测试各写一份集成测试清单（只看不改）。
#[tauri::command]
pub async fn studio_integration_draft(handle: AppHandle, studio: State<'_, Studio>, project_id: String, env: String, comment: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, REVIEW.to_string(), Action::IntegrationDraft { env, comment })
}

/// 确认集成测试清单：写进项目并提交。
#[tauri::command]
pub async fn studio_integration_enable(handle: AppHandle, studio: State<'_, Studio>, project_id: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, REVIEW.to_string(), Action::IntegrationEnable)
}

/// bug 页：主分支上的全部 bug，没关闭的在前。
#[tauri::command]
pub async fn studio_bugs(studio: State<'_, Studio>, project_id: String) -> Result<Vec<bugs::BugItem>> {
    let app = data()?;
    let running = running_in(&studio, &project_id);
    bugs::view_in(&app, &project(&app, &project_id)?, &running).map_err(text)
}

/// 修复 bug：改为修复中，交给开发在对话里改（和对话共用“正在执行”）。
#[tauri::command]
pub async fn studio_bug_fix(handle: AppHandle, studio: State<'_, Studio>, project_id: String, bug: String) -> Result<String> {
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    vibe::check_fix_bug(&app, &target, &bug).map_err(text)?;
    let chat = vibe::create(&mut app, &target, "").map_err(text)?;
    start(handle, studio.inner().clone(), project_id, chat.clone(), Action::FixBug(bug))?;
    Ok(chat)
}

/// 把修复中的退回未修复；开发正在改时不行。
#[tauri::command]
pub async fn studio_bug_reopen(studio: State<'_, Studio>, project_id: String, bug: String) -> Result<()> {
    let app = data()?;
    let target = project(&app, &project_id)?;
    let fix = bugs::view_in(&app, &target, &running_in(&studio, &project_id)).map_err(text)?.into_iter().find(|b| b.id == bug).and_then(|b| b.fix);
    if fix.is_some_and(|f| f.state == "working") {
        return Err("开发正在对话里执行，等它停下再退回".into());
    }
    bugs::reopen(&target, &bug).await.map_err(text)
}

/// 人关掉一个 bug（比如 AI 误报）。
#[tauri::command]
pub async fn studio_bug_close(project_id: String, bug: String) -> Result<()> {
    let app = data()?;
    bugs::close(&project(&app, &project_id)?, &bug).await.map_err(text)
}

/// 用例页：整个项目的用例，按业务功能分组（读主分支）。
#[tauri::command]
pub async fn studio_cases(project_id: String, env: String) -> Result<cases::View> {
    let app = data()?;
    cases::view_on(&app, &project(&app, &project_id)?, &env).map_err(text)
}

/// 认可 AI 可以访问这个环境的远程域名。
#[tauri::command]
pub async fn studio_integration_confirm(handle: AppHandle, project_id: String, env: String) -> Result<()> {
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    integration::confirm(&mut app, &target, &env).map_err(text)?;
    let _ = handle.emit("studio://changed", ());
    Ok(())
}

#[tauri::command]
pub async fn studio_integration_remove(handle: AppHandle, project_id: String, env: String) -> Result<()> {
    let app = data()?;
    integration::remove(&project(&app, &project_id)?, &env).await.map_err(text)?;
    let _ = handle.emit("studio://changed", ());
    Ok(())
}

/// 在主目录跑单元测试，记下用例的结果：给了 case 只记这一条，给了 requirement 记这个需求的，都不给是全部。
/// 占用“正在执行”的键是 ALL_CASES（同一项目同时只跑一个）。
#[tauri::command]
pub async fn studio_run_all_cases(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: Option<String>, case: Option<String>) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, ALL_CASES.to_string(), Action::RunAllCases(scope_of(requirement, case)))
}

fn scope_of(requirement: Option<String>, case: Option<String>) -> cases::Scope {
    match (case, requirement) {
        (Some(case), _) => cases::Scope::Case(case),
        (None, Some(requirement)) => cases::Scope::Requirement(requirement),
        (None, None) => cases::Scope::All,
    }
}

#[tauri::command]
pub async fn studio_decline_split(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String) -> Result<()> {
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    flow::decline_split(&mut app, &target, &requirement).await.map_err(text)?;
    start(handle, studio.inner().clone(), project_id, requirement, Action::Advance)
}


#[tauri::command]
pub async fn studio_revise(
    handle: AppHandle,
    studio: State<'_, Studio>,
    project_id: String,
    requirement: String,
    role: String,
    comment: String,
) -> Result<()> {
    if comment.trim().is_empty() {
        return Err("请写下要改什么".into());
    }
    let role = Role::parse(&role).map_err(text)?;
    start(handle, studio.inner().clone(), project_id, requirement, Action::Revise(role, comment))
}

#[tauri::command]
pub async fn studio_respond_approval(handle: AppHandle, studio: State<'_, Studio>, id: String, allow: bool, answers: Option<serde_json::Value>) -> Result<()> {
    let entry = studio.0.lock().unwrap().approvals.remove(&id);
    let (_, sender) = entry.ok_or("这个审批已经处理过或失效了")?;
    let reply = match (allow, answers) {
        (true, Some(answers)) => Reply::Answers(answers),
        (true, None) => Reply::Allow,
        (false, _) => Reply::Deny,
    };
    // 接收端不在了说明那次执行已经结束
    let _ = sender.send(reply);
    let _ = handle.emit("studio://changed", ());
    Ok(())
}

// ---- 模型与设置 ----

fn data_root() -> Result<PathBuf> {
    Ok(data()?.root().to_path_buf())
}

#[tauri::command]
pub async fn studio_rules(key: String) -> Result<String> {
    settings::rules(&data_root()?, &key).map_err(text)
}

#[tauri::command]
pub async fn studio_save_rules(key: String, content: String) -> Result<()> {
    settings::save_rules(&data_root()?, &key, &content).map_err(text)
}

fn change(edit: impl FnOnce(&mut Settings) -> Result<()>) -> Result<()> {
    let root = data_root()?;
    let mut current = settings::load(&root).map_err(text)?;
    edit(&mut current)?;
    settings::save(&root, &current).map_err(text)?;
    keep_awake::set_enabled(current.keep_awake);
    Ok(())
}

#[derive(Serialize)]
pub struct Engine {
    provider: &'static str,
    label: &'static str,
    enabled: bool,
    installed: bool,
    version: String,
    program: String,
}

#[derive(Serialize)]
pub struct RoleSetting {
    key: &'static str,
    name: &'static str,
    engine: String,
    model: String,
}

#[derive(Serialize)]
pub struct ModelsPage {
    engines: Vec<Engine>,
    models: Vec<Model>,
    roles: Vec<RoleSetting>,
}

fn copilot_program(current: &Settings) -> String {
    Some(current.copilot_program.trim().to_string()).filter(|p| !p.is_empty()).unwrap_or_else(|| "copilot".into())
}

async fn version_of(program: &str) -> Option<String> {
    claude::detect(program).await.ok()
}

#[tauri::command]
pub async fn studio_models() -> Result<ModelsPage> {
    let root = data_root()?;
    let current = settings::load(&root).map_err(text)?;
    let mut engines = Vec::new();
    for (provider, label, program) in [("claude", "Claude Code", "claude".to_string()), ("copilot", "GitHub Copilot CLI", copilot_program(&current)), ("codex", "Codex CLI", codex::default_program()), ("antigravity", "Antigravity CLI", antigravity::default_program())] {
        let version = version_of(&program).await;
        engines.push(Engine {
            provider,
            label,
            enabled: !current.disabled_engines.iter().any(|e| e == provider),
            installed: version.is_some(),
            version: version.unwrap_or_default(),
            program,
        });
    }
    let roles = Role::ALL
        .into_iter()
        .map(|r| {
            let config = crewforge_studio::role::load_config(&root, r).map_err(text)?;
            Ok(RoleSetting { key: r.key(), name: r.name(), engine: config.engine, model: config.model })
        })
        .collect::<Result<_>>()?;
    Ok(ModelsPage { engines, models: current.models, roles })
}

#[tauri::command]
pub async fn studio_set_role(role: String, engine: String, model: String) -> Result<()> {
    let role = Role::parse(&role).map_err(text)?;
    crewforge_studio::role::save_config(&data_root()?, role, &engine, &model).map_err(text)
}

#[tauri::command]
pub async fn studio_set_engine_enabled(provider: String, enabled: bool) -> Result<()> {
    change(|s| {
        s.disabled_engines.retain(|e| *e != provider);
        if !enabled {
            s.disabled_engines.push(provider);
        }
        Ok(())
    })
}

#[tauri::command]
pub async fn studio_add_model(provider: String, model_id: String, label: String) -> Result<()> {
    change(|s| {
        let model_id = model_id.trim().to_string();
        if model_id.is_empty() || s.models.iter().any(|m| m.provider == provider && m.model_id == model_id) {
            return Err("模型名为空，或已经在清单里".into());
        }
        s.models.push(Model { provider, model_id, label: label.trim().into(), note: String::new(), enabled: true, builtin: false });
        Ok(())
    })
}

#[tauri::command]
pub async fn studio_set_model_enabled(provider: String, model_id: String, enabled: bool) -> Result<()> {
    change(|s| {
        let found = s.models.iter_mut().find(|m| m.provider == provider && m.model_id == model_id);
        found.ok_or("清单里没有这个模型")?.enabled = enabled;
        Ok(())
    })
}

#[tauri::command]
pub async fn studio_remove_model(provider: String, model_id: String) -> Result<()> {
    change(|s| {
        s.models.retain(|m| m.builtin || m.provider != provider || m.model_id != model_id);
        Ok(())
    })
}

#[tauri::command]
pub async fn studio_set_copilot_program(path: String) -> Result<()> {
    change(|s| {
        s.copilot_program = path.trim().into();
        Ok(())
    })
}

fn add_discovered(provider: &str, ids: Vec<String>) -> Result<usize> {
    let mut added = 0;
    change(|s| {
        added = s.merge_models(provider, ids.into_iter().map(|id| (id.clone(), id, None)).collect());
        Ok(())
    })?;
    Ok(added)
}

/// 读 Claude Code 列出的模型（当前账号能用的）。返回给人看的结果；有新模型要先升级才能用时一并说明。
#[tauri::command]
pub async fn studio_discover_claude_models() -> Result<String> {
    let found = claude_models::list("claude").await.map_err(text)?;
    if found.list.is_empty() {
        return Err("Claude Code 给出的模型清单是空的（版本可能变了）。可以手动添加模型。".into());
    }
    let mut added = 0;
    change(|s| {
        added = s.merge_models("claude", found.list.into_iter().map(|m| (m.id, m.label, m.points_to)).collect());
        Ok(())
    })?;
    let mut note = format!("已读取模型清单：新增 {added} 个");
    // 读不到就不提示，不影响同步
    let home = std::env::var_os("CLAUDE_CONFIG_DIR").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default();
    let locked = claude_models::locked(&std::fs::read_to_string(home.join(".claude.json")).unwrap_or_default(), &found.version);
    if !locked.is_empty() {
        let list: Vec<String> = locked.iter().map(|(name, version)| format!("{name}（要 {version} 以上）")).collect();
        note += &format!("。还有新模型要先升级 Claude Code 才能用：{}。现在是 {}，在终端运行 claude update 升级后再同步一次", list.join("、"), found.version);
    }
    Ok(note)
}

#[tauri::command]
pub async fn studio_discover_copilot_models() -> Result<usize> {
    let program = copilot_program(&settings::load(&data_root()?).map_err(text)?);
    let out = tokio::process::Command::new(&program).args(["help", "config"]).output().await.map_err(|e| format!("无法运行 {program}：{e}"))?;
    let ids = parse_copilot_models(&String::from_utf8_lossy(&out.stdout));
    if ids.is_empty() {
        return Err("没有从 Copilot CLI 的说明里读到模型清单（版本可能变了）。可以手动添加模型。".into());
    }
    add_discovered("copilot", ids)
}

/// 读 Codex 缓存在本机的模型清单（它登录账号能用的那些）。
#[tauri::command]
pub async fn studio_discover_codex_models() -> Result<usize> {
    let cache = std::fs::read_to_string(codex::home().join("models_cache.json")).map_err(|e| format!("读不到 Codex 的模型清单：{e}。先运行一次 Codex，或手动添加模型。"))?;
    let ids = codex::parse_models_cache(&cache);
    if ids.is_empty() {
        return Err("Codex 的模型清单是空的（版本可能变了）。可以手动添加模型。".into());
    }
    add_discovered("codex", ids)
}

#[tauri::command]
pub async fn studio_discover_antigravity_models() -> Result<usize> {
    let program = antigravity::default_program();
    let out = tokio::process::Command::new(&program).arg("models").output().await.map_err(|e| format!("无法运行 {program}：{e}"))?;
    let ids = antigravity::parse_models(&String::from_utf8_lossy(&out.stdout));
    if ids.is_empty() {
        return Err("没有读到模型清单（可能还没运行 agy login）。可以手动添加模型。".into());
    }
    add_discovered("antigravity", ids)
}

/// 把 Copilot CLI 装到应用自己的数据目录（不动系统全局），并记下路径。
#[tauri::command]
pub async fn studio_install_copilot() -> Result<String> {
    let dir = data_root()?.join("tools");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let out = tokio::process::Command::new("npm").args(["install", "--prefix"]).arg(&dir).arg("@github/copilot").output().await
        .map_err(|e| format!("无法运行 npm：{e}。请先安装 Node.js"))?;
    if !out.status.success() {
        return Err(format!("安装失败：{}", String::from_utf8_lossy(&out.stderr).chars().take(400).collect::<String>()));
    }
    let bin = dir.join("node_modules/.bin/copilot").to_string_lossy().into_owned();
    studio_set_copilot_program(bin.clone()).await?;
    version_of(&bin).await.ok_or_else(|| "已安装，但无法运行".to_string())
}

#[derive(Serialize)]
pub struct Domain {
    domain: String,
    warning: Option<String>,
}

#[derive(Serialize)]
pub struct SettingsPage {
    settings: Settings,
    builtin_domains: Vec<&'static str>,
    domains: Vec<Domain>,
    claude_version: String,
    data_dir: String,
}

#[tauri::command]
pub async fn studio_settings() -> Result<SettingsPage> {
    let root = data_root()?;
    let current = settings::load(&root).map_err(text)?;
    Ok(SettingsPage {
        builtin_domains: BUILTIN_DOMAINS.to_vec(),
        domains: current
            .sandbox_domains
            .iter()
            .map(|d| Domain { domain: d.clone(), warning: sandbox::shared_host_warning(d) })
            .collect(),
        claude_version: claude::detect("claude").await.unwrap_or_else(|e| format!("未检测到：{e}")),
        data_dir: root.to_string_lossy().into_owned(),
        settings: current,
    })
}

#[tauri::command]
pub async fn studio_save_limits(concurrency: u32, silence_minutes: u32, pause_at_percent: u32, paused: bool, keep_awake: bool) -> Result<()> {
    change(|s| {
        s.concurrency = concurrency.clamp(1, 50);
        s.silence_minutes = silence_minutes;
        s.pause_at_percent = pause_at_percent.min(100);
        s.paused = paused;
        s.keep_awake = keep_awake;
        Ok(())
    })
}

/// 加入前先看：规整后的域名、是否共享托管（要提醒风险）。
#[tauri::command]
pub async fn studio_check_domain(domain: String) -> Result<Domain> {
    let domain = sandbox::normalize_domain(&domain).map_err(text)?;
    Ok(Domain { warning: sandbox::shared_host_warning(&domain), domain })
}

#[tauri::command]
pub async fn studio_add_domain(domain: String) -> Result<()> {
    let domain = sandbox::normalize_domain(&domain).map_err(text)?;
    change(|s| {
        if !s.sandbox_domains.contains(&domain) && !BUILTIN_DOMAINS.contains(&domain.as_str()) {
            s.sandbox_domains.push(domain);
        }
        Ok(())
    })
}

#[tauri::command]
pub async fn studio_remove_domain(domain: String) -> Result<()> {
    change(|s| {
        s.sandbox_domains.retain(|d| *d != domain);
        Ok(())
    })
}

// ---- 实施与项目准备 ----

#[tauri::command]
pub async fn studio_implement_task(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String, task: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, requirement, Action::ImplementTask(task))
}

#[tauri::command]
pub async fn studio_implement(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, requirement, Action::Implement)
}

#[tauri::command]
pub async fn studio_accept(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, requirement, Action::Accept)
}

#[tauri::command]
pub async fn studio_unblock(
    handle: AppHandle,
    studio: State<'_, Studio>,
    project_id: String,
    requirement: String,
    role: String,
    comment: String,
) -> Result<()> {
    let role = Role::parse(&role).map_err(text)?;
    start(handle, studio.inner().clone(), project_id, requirement, Action::Unblock(role, comment))
}

/// 停在实施中或测试时对正在做的角色说话，它接着做。
#[tauri::command]
pub async fn studio_task_say(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String, message: String) -> Result<()> {
    if message.trim().is_empty() {
        return Err("请写下要说什么".into());
    }
    start(handle, studio.inner().clone(), project_id, requirement, Action::TaskSay(message))
}

/// 阻塞的任务其实做完了，只是测试因为环境原因没过：什么都不改，重跑测试。
#[tauri::command]
pub async fn studio_retest(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, requirement, Action::Retest)
}

/// 任务要改架构，架构会话里已经改好：并入新的总体设计，交给测试核对后实现。
#[tauri::command]
pub async fn studio_task_arch_resume(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, requirement, Action::TaskArchResume)
}

/// 任务要改架构，人决定不改：架构师给出现有架构下的做法，交给开发。
#[tauri::command]
pub async fn studio_task_arch_decline(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, requirement, Action::TaskArchDecline)
}

// ---- 对话 ----

#[derive(Serialize)]
pub struct ChatDetail {
    view: vibe::View,
    running: bool,
    activity: Vec<String>,
}

#[tauri::command]
pub async fn studio_chat(studio: State<'_, Studio>, project_id: String, chat: String, requirement: String) -> Result<ChatDetail> {
    let app = data()?;
    let target = project(&app, &project_id)?;
    let mut view = vibe::view(&app, &target, &chat, &requirement).map_err(text)?;
    let key = (project_id, chat);
    let (running, activity) = {
        let shared = studio.0.lock().unwrap();
        (shared.running.contains(&key), shared.activity.get(&key).cloned().unwrap_or_default())
    };
    if !running && (view.status == vibe::REVIEW || view.status == vibe::ESCALATE) {
        view.diff = implement::diff(&app, &target, &view.id).await.map_err(text)?;
    }
    Ok(ChatDetail { view, running, activity })
}

/// 左侧列表里的对话，最近活动的在前。
#[tauri::command]
pub async fn studio_chats(project_id: String) -> Result<Vec<vibe::Chat>> {
    let app = data()?;
    vibe::list(&app, &project(&app, &project_id)?).map_err(text)
}

#[derive(Serialize)]
pub struct UnitDetail {
    view: unit::View,
    /// 正在跑测试，或正在验证清单
    running: bool,
    /// 架构师正在整理清单
    drafting: bool,
    /// 还能在哪些需求或对话的工作区里跑
    places: Vec<unit::Place>,
}

/// 单元测试页：有哪些测试、每条最近一次的结果，或等你确认的测试清单。
#[tauri::command]
pub async fn studio_unit_view(handle: AppHandle, studio: State<'_, Studio>, project_id: String, workspace: String) -> Result<UnitDetail> {
    let app = data()?;
    let target = project(&app, &project_id)?;
    let view = unit::view_in(&app, &target, &workspace).await.map_err(text)?;
    let places = unit::places(&app, &target).await.map_err(text)?;
    // 列测试可能要编译：先给上次的列表，后台更新完再通知页面
    if view.suites.iter().any(|s| s.listing) {
        tauri::async_runtime::spawn(async move {
            let Ok(app) = data() else { return };
            if unit::refresh(&app, &target, &workspace).await.unwrap_or(false) {
                let _ = handle.emit("studio://changed", ());
            }
        });
    }
    let shared = studio.0.lock().unwrap();
    let on = |key: &str| shared.running.contains(&(project_id.clone(), key.to_string()));
    Ok(UnitDetail { view, running: on(UNIT_PICK), drafting: on(REVIEW), places })
}

/// 让架构师读现有脚本，整理测试清单（只看不改）。
#[tauri::command]
pub async fn studio_unit_draft(handle: AppHandle, studio: State<'_, Studio>, project_id: String, comment: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, REVIEW.to_string(), Action::UnitDraft(comment))
}

/// 确认测试清单：验证能用之后写进项目并提交。
#[tauri::command]
pub async fn studio_unit_enable(handle: AppHandle, studio: State<'_, Studio>, project_id: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, UNIT_PICK.to_string(), Action::UnitEnable)
}

/// 跑一条、一个文件或一个模块。
#[tauri::command]
pub async fn studio_unit_run(handle: AppHandle, studio: State<'_, Studio>, project_id: String, pick: unit::Pick) -> Result<()> {
    // 角色正在这个工作区里改代码：跑出来的结果说不清是哪一版的
    let thread = pick.workspace.clone();
    if !thread.is_empty() && studio.0.lock().unwrap().running.contains(&(project_id.clone(), thread)) {
        return Err("这个需求或对话正在执行，等它停下再跑".into());
    }
    start(handle, studio.inner().clone(), project_id, UNIT_PICK.to_string(), Action::UnitRun(pick))
}

/// 正在跑的测试各跑到哪了，按需求号（或单元测试页、用例页的编号）。界面每两秒取一次。
#[tauri::command]
pub async fn studio_progress(project_id: String) -> Result<std::collections::BTreeMap<String, crewforge_studio::progress::Progress>> {
    Ok(crewforge_studio::progress::of(&project_id))
}

/// 门禁建议：让架构师判断还没接入的门禁该接入、不适用还是保持待定（只看不改）。和整理需求共用只读工作区，不能同时跑。
#[tauri::command]
pub async fn studio_gates_review(handle: AppHandle, studio: State<'_, Studio>, project_id: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, REVIEW.to_string(), Action::GatesReview)
}

#[derive(Serialize)]
pub struct GatesView {
    review: gates::Review,
    running: bool,
}

#[tauri::command]
pub async fn studio_gates_view(studio: State<'_, Studio>, project_id: String) -> Result<GatesView> {
    let app = data()?;
    let review = gates::latest(&app, &project(&app, &project_id)?).map_err(text)?;
    let running = studio.0.lock().unwrap().running.contains(&(project_id, REVIEW.to_string()));
    Ok(GatesView { review, running })
}

/// 把人勾选的门禁建议交给开发，在对话模式里改（改检查配置会停下给人看）。
#[tauri::command]
pub async fn studio_gates_apply(handle: AppHandle, studio: State<'_, Studio>, project_id: String, gates: Vec<String>) -> Result<String> {
    let app = data()?;
    let review = gates::latest(&app, &project(&app, &project_id)?).map_err(text)?;
    if gates.is_empty() {
        return Err("没有勾选要改的门禁".into());
    }
    say(handle, studio.inner(), project_id, String::new(), "", Role::Developer, gates::instruction_for(&review, &gates))
}

#[tauri::command]
pub async fn studio_chat_send(handle: AppHandle, studio: State<'_, Studio>, project_id: String, chat: String, requirement: String, role: String, message: String) -> Result<String> {
    if message.trim().is_empty() {
        return Err("请写下要说的话".into());
    }
    say(handle, studio.inner(), project_id, chat, &requirement, Role::parse(&role).map_err(text)?, message)
}

/// 在对话里说一句，返回对话编号；`chat` 为空时先开一条新的，挂在 `requirement` 下（空是普通对话）。
fn say(handle: AppHandle, studio: &Studio, project_id: String, chat: String, requirement: &str, role: Role, message: String) -> Result<String> {
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    vibe::check_send(&app, &target, &chat, requirement).map_err(text)?;
    let chat = if chat.is_empty() { vibe::create(&mut app, &target, requirement).map_err(text)? } else { chat };
    start(handle, studio.clone(), project_id, chat.clone(), Action::Chat(role, message))?;
    Ok(chat)
}

fn running_in(studio: &Studio, project_id: &str) -> Vec<String> {
    studio.0.lock().unwrap().running.iter().filter(|(p, _)| p == project_id).map(|(_, k)| k.clone()).collect()
}

/// 选对话里这个角色用的引擎和模型（按项目记住，不改“模型”页的配置）；引擎传空恢复跟随。
#[tauri::command]
pub async fn studio_chat_pick(project_id: String, role: String, engine: String, model: String) -> Result<()> {
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    vibe::pick(&mut app, &target, Role::parse(&role).map_err(text)?, &engine, &model).map_err(text)
}

#[tauri::command]
pub async fn studio_chat_accept(handle: AppHandle, studio: State<'_, Studio>, project_id: String, chat: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, chat, Action::ChatAccept)
}

/// 对话没在执行，也没被终端接管。
fn chat_idle(handle: &AppHandle, studio: &Studio, project_id: &str, chat: &str) -> Result<()> {
    let key = (project_id.to_string(), chat.to_string());
    if studio.0.lock().unwrap().running.contains(&key) {
        return Err("正在执行中，等它结束".into());
    }
    if held(handle, &key) {
        return Err(HELD.into());
    }
    Ok(())
}

#[derive(Serialize)]
pub struct ArchDetail {
    view: arch::View,
    running: bool,
    activity: Vec<String>,
}

/// 架构会话：只有一个，从“总体设计”标签进入。
#[tauri::command]
pub async fn studio_arch(studio: State<'_, Studio>, project_id: String) -> Result<ArchDetail> {
    let app = data()?;
    let view = arch::view(&app, &project(&app, &project_id)?).await.map_err(text)?;
    let key = (project_id, ARCH.to_string());
    let shared = studio.0.lock().unwrap();
    Ok(ArchDetail { view, running: shared.running.contains(&key), activity: shared.activity.get(&key).cloned().unwrap_or_default() })
}

#[tauri::command]
pub async fn studio_arch_send(handle: AppHandle, studio: State<'_, Studio>, project_id: String, message: String) -> Result<()> {
    if message.trim().is_empty() {
        return Err("请写下要说的话".into());
    }
    start(handle, studio.inner().clone(), project_id, ARCH.to_string(), Action::ArchSend(message))
}

#[tauri::command]
pub async fn studio_arch_accept(handle: AppHandle, studio: State<'_, Studio>, project_id: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, ARCH.to_string(), Action::ArchAccept)
}

/// 压缩架构会话的上下文，会话继续沿用。
#[tauri::command]
pub async fn studio_arch_compact(handle: AppHandle, studio: State<'_, Studio>, project_id: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, ARCH.to_string(), Action::ArchCompact)
}

/// 放弃还没合并的改动。
#[tauri::command]
pub async fn studio_arch_discard(handle: AppHandle, studio: State<'_, Studio>, project_id: String) -> Result<()> {
    let key = (project_id.clone(), ARCH.to_string());
    if studio.0.lock().unwrap().running.contains(&key) {
        return Err("正在执行中，等它结束或先停止".into());
    }
    // 接管的终端里可能有还没提交的改动
    if held(&handle, &key) {
        return Err(HELD.into());
    }
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    arch::discard(&mut app, &target).await.map_err(text)
}

#[tauri::command]
pub async fn studio_chat_close(handle: AppHandle, studio: State<'_, Studio>, project_id: String, chat: String) -> Result<()> {
    chat_idle(&handle, studio.inner(), &project_id, &chat)?;
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    vibe::close(&mut app, &target, &chat).await.map_err(text)
}

/// 归档了的需求。
#[tauri::command]
pub async fn studio_archived_requirements(project_id: String) -> Result<Vec<String>> {
    let app = data()?;
    vibe::archived_requirements(&app, &project(&app, &project_id)?).map_err(text)
}

/// 归档或放回来：对话，或已经结束的需求。
#[tauri::command]
pub async fn studio_chat_archive(handle: AppHandle, studio: State<'_, Studio>, project_id: String, chat: String, archived: bool) -> Result<()> {
    chat_idle(&handle, studio.inner(), &project_id, &chat)?;
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    vibe::archive(&mut app, &target, &chat, archived).await.map_err(text)
}

/// 删除对话，找不回来；界面先让人确认。
#[tauri::command]
pub async fn studio_chat_delete(handle: AppHandle, studio: State<'_, Studio>, project_id: String, chat: String) -> Result<()> {
    chat_idle(&handle, studio.inner(), &project_id, &chat)?;
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    vibe::delete(&mut app, &target, &chat).await.map_err(text)
}

/// 把对话转成需求并立刻开始走流程。
#[tauri::command]
pub async fn studio_chat_convert(handle: AppHandle, studio: State<'_, Studio>, project_id: String, chat: String, name: String) -> Result<Summary> {
    chat_idle(&handle, studio.inner(), &project_id, &chat)?;
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    let summary = vibe::convert(&mut app, &target, &chat, &name).await.map_err(text)?;
    start(handle, studio.inner().clone(), project_id, summary.id.clone(), Action::Advance)?;
    Ok(summary)
}

#[tauri::command]
pub async fn studio_docs(project_id: String) -> Result<docs::View> {
    let app = data()?;
    docs::view(&app, &project(&app, &project_id)?).await.map_err(text)
}

#[tauri::command]
pub async fn studio_project_standards(project_id: String) -> Result<standards::View> {
    let app = data()?;
    standards::view(app.root(), &project(&app, &project_id)?).await.map_err(text)
}

/// 会话页：项目里所有 agent 会话，活跃的在最上面。
#[tauri::command]
pub async fn studio_sessions(studio: State<'_, Studio>, project_id: String) -> Result<Vec<sessions::Session>> {
    let app = data()?;
    let running: Vec<String> = studio.0.lock().unwrap().running.iter().filter(|(p, _)| *p == project_id).map(|(_, k)| k.clone()).collect();
    sessions::list(&app, &project(&app, &project_id)?, &running).map_err(text)
}

/// 一个会话自己的对话内容。
#[tauri::command]
pub async fn studio_session_transcript(project_id: String, session: String) -> Result<Vec<transcript::Entry>> {
    let app = data()?;
    sessions::transcript(&app, &project(&app, &project_id)?, &session).map_err(text)
}

/// 项目里检查脚本的更新和旧布局迁移：看状态、准备（改到单独分支）、合并、放弃。不经过模型，很快。
#[tauri::command]
pub async fn studio_upgrade(project_id: String) -> Result<upgrade::View> {
    let app = data()?;
    upgrade::view(&app, &project(&app, &project_id)?).await.map_err(text)
}

#[tauri::command]
pub async fn studio_upgrade_prepare(project_id: String) -> Result<()> {
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    upgrade::prepare(&mut app, &target).await.map_err(text)
}

#[tauri::command]
pub async fn studio_upgrade_accept(project_id: String) -> Result<()> {
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    upgrade::accept(&mut app, &target).await.map_err(text)
}

#[tauri::command]
pub async fn studio_upgrade_discard(project_id: String) -> Result<()> {
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    upgrade::discard(&mut app, &target).await.map_err(text)
}

// ---- 目录 ----

#[tauri::command]
pub async fn studio_files(project_id: String, workspace: String) -> Result<files::Listing> {
    let app = data()?;
    files::list(app.root(), &project(&app, &project_id)?, &workspace).await.map_err(text)
}

#[tauri::command]
pub async fn studio_file(project_id: String, workspace: String, path: String) -> Result<files::Content> {
    let app = data()?;
    files::read(app.root(), &project(&app, &project_id)?, &workspace, &path).map_err(text)
}

#[tauri::command]
pub async fn studio_changes(project_id: String, workspace: String) -> Result<Vec<files::Change>> {
    let app = data()?;
    files::changes(app.root(), &project(&app, &project_id)?, &workspace).await.map_err(text)
}

#[tauri::command]
pub async fn studio_search(project_id: String, workspace: String, query: String) -> Result<files::Found> {
    let app = data()?;
    files::search(app.root(), &project(&app, &project_id)?, &workspace, &query).await.map_err(text)
}

#[tauri::command]
pub async fn studio_reveal(project_id: String, workspace: String, path: String) -> Result<()> {
    let app = data()?;
    let full = files::resolve(app.root(), &project(&app, &project_id)?, &workspace, &path).map_err(text)?;
    tokio::process::Command::new("open").arg("-R").arg(full).status().await.map_err(|e| format!("无法打开访达：{e}"))?;
    Ok(())
}

// ---- 执行记录 ----

#[tauri::command]
pub async fn studio_transcript(project_id: String, thread: String) -> Result<Vec<transcript::Entry>> {
    let app = data()?;
    // 编号只能是需求号、对话号或 arch，避免拼出别的路径
    let valid = thread == ARCH || !thread.is_empty() && thread.strip_prefix('v').unwrap_or(&thread).chars().all(|c| c.is_ascii_digit());
    if !valid {
        return Err(format!("编号不对：{thread}"));
    }
    spent::transcript(&app, &project(&app, &project_id)?.id, &thread, 400).map_err(text)
}

#[tauri::command]
pub async fn studio_stop(project_id: String, thread: String) -> Result<bool> {
    if thread == IMPORT {
        return Ok(import::stop(&project_id));
    }
    Ok(crewforge_studio::session::stop(&project_id, &thread))
}

// ---- 浏览器页：项目共用的浏览器，和各工作区自己的产品服务 ----

/// 目录和调试环境。`workspace` 是需求号、对话号、aitest，或 [`debug::PERSON`]（提出人自己的标签页和模拟器，不要求有工作区）。
fn debugging(project_id: &str, workspace: &str) -> Result<(Arc<debug::Host>, PathBuf)> {
    if workspace.is_empty() {
        return Err("项目主目录没有自己的产品服务：选一个已经过了“设计”的需求，或者一个对话".into());
    }
    let app = data()?;
    let project = project(&app, project_id)?;
    let dir = match workspace {
        debug::PERSON => {
            // 先登记清单里的产品地址，提出人在那里的登录才会留着。没有清单也能用
            let _ = integration::tools(app.root(), &project);
            let me = crewforge_engine::workspace::WorkspaceManager::new(app.root()).worktree_path(&project.path, debug::PERSON);
            debug::host(app.root()).and_then(|h| h.set_source(&me, &project.path)).map_err(text)?;
            me
        }
        AI_TEST => integration::tools(app.root(), &project).map_err(text)?,
        _ => files::root_of(app.root(), &project, workspace).map_err(text)?,
    };
    Ok((debug::host(app.root()).map_err(text)?, dir))
}

#[tauri::command]
pub async fn studio_browser(project_id: String, workspace: String) -> Result<debug::Overview> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    host.overview(&dir).await.map_err(text)
}

/// `command` 是人看着确认的那条。
#[tauri::command]
pub async fn studio_browser_confirm(project_id: String, workspace: String, command: String) -> Result<()> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    host.confirm_shown(&dir, &command).map_err(text)
}

/// `action`：start | restart | stop
#[tauri::command]
pub async fn studio_browser_service(project_id: String, workspace: String, action: String) -> Result<()> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    match action.as_str() {
        "start" => host.start_service(&dir).await.map(|_| ()),
        "restart" => host.restart_service(&dir).await.map(|_| ()),
        "stop" => host.stop_service(&dir).await,
        _ => return Err(format!("没有这个操作：{action}")),
    }
    .map_err(text)
}

#[tauri::command]
pub async fn studio_browser_show(project_id: String, workspace: String) -> Result<()> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    host.show_browser(&dir).await.map_err(text)
}

#[tauri::command]
pub async fn studio_browser_resize(project_id: String, workspace: String, width: u32, height: u32) -> Result<()> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    host.resize_browser(&dir, width, height).await.map_err(text)
}

/// 比 `after` 新的一帧：（编号，JPEG 的 base64，页面的 CSS 大小）；暂时没有变化是 null。
#[tauri::command]
pub async fn studio_browser_frame(project_id: String, workspace: String, after: u64) -> Result<Option<(u64, String, (u32, u32))>> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    Ok(host.frame(&dir, after).await.map_err(text)?.map(|(number, data, size)| (number, data.to_string(), size)))
}

#[tauri::command]
pub async fn studio_browser_view(project_id: String, workspace: String, device: Option<String>, scheme: Option<String>) -> Result<()> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    host.set_view(&dir, device.as_deref(), scheme.as_deref()).await.map_err(text)
}

#[tauri::command]
pub async fn studio_browser_choices(project_id: String, workspace: String) -> Result<Option<debug::Choices>> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    host.choices(&dir).await.map_err(text)
}

#[tauri::command]
pub async fn studio_browser_choose(project_id: String, workspace: String, index: u32) -> Result<()> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    host.choose(&dir, index).await.map_err(text)
}

#[tauri::command]
pub async fn studio_browser_files(project_id: String, workspace: String, files: Vec<String>) -> Result<()> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    host.give_files(&dir, &files).await.map_err(text)
}

#[tauri::command]
pub async fn studio_browser_element(project_id: String, workspace: String, x: f64, y: f64) -> Result<Option<debug::Element>> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    host.element_at(&dir, x, y).await.map_err(text)
}

/// 在访达里指给人看页面下载的文件。
#[tauri::command]
pub async fn studio_browser_reveal(path: String) -> Result<()> {
    tokio::process::Command::new("open").arg("-R").arg(path).status().await.map_err(|e| format!("无法打开访达：{e}"))?;
    Ok(())
}

#[tauri::command]
pub async fn studio_browser_pointer(project_id: String, workspace: String) -> Result<Option<debug::Spot>> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    host.pointer(&dir).map_err(text)
}

#[tauri::command]
pub async fn studio_phone_pointer(project_id: String, workspace: String) -> Result<Option<debug::Spot>> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    host.phone_pointer(&dir).map_err(text)
}

#[tauri::command]
pub async fn studio_browser_input(project_id: String, workspace: String, events: Vec<debug::Input>) -> Result<()> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    host.input(&dir, &events).await.map_err(text)
}

#[tauri::command]
pub async fn studio_browser_copy(project_id: String, workspace: String, cut: bool) -> Result<String> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    host.copy(&dir, cut).await.map_err(text)
}

#[tauri::command]
pub async fn studio_browser_go(project_id: String, workspace: String, go: debug::Go) -> Result<()> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    host.go(&dir, &go).await.map_err(text)
}

// ---- 模拟器页：提出人自己的、和各工作区的虚拟 iPhone ----

#[tauri::command]
pub async fn studio_phone(project_id: String, workspace: String) -> Result<debug::PhoneOverview> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    host.phone_overview(&dir).map_err(text)
}

/// `command` 是人看着确认的那条。
#[tauri::command]
pub async fn studio_phone_confirm(project_id: String, workspace: String, command: String) -> Result<()> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    host.confirm_mobile_shown(&dir, &command).map_err(text)
}

/// 编译、安装、打开，做完才返回；进度看 `studio_phone`。
#[tauri::command]
pub async fn studio_phone_run(project_id: String, workspace: String) -> Result<()> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    host.run_app(&dir).await.map_err(text)
}

#[tauri::command]
pub async fn studio_phone_stop(project_id: String, workspace: String) -> Result<()> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    host.stop_phone(&dir).await.map_err(text)
}

/// 编译输出和应用最近的日志。
#[tauri::command]
pub async fn studio_phone_log(project_id: String, workspace: String) -> Result<String> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    host.phone_log(&dir, 200).await.map_err(text)
}

/// 现在的画面；和 `seen` 一样是 null。
#[tauri::command]
pub async fn studio_phone_picture(project_id: String, workspace: String, seen: String) -> Result<Option<debug::Picture>> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    host.phone_picture(&dir, &seen).await.map_err(text)
}

#[tauri::command]
pub async fn studio_phone_touch(project_id: String, workspace: String, touch: debug::Touch) -> Result<()> {
    let (host, dir) = debugging(&project_id, &workspace)?;
    host.touch_phone(&dir, &touch).await.map_err(text)
}

// ---- 终端 ----

#[tauri::command]
pub async fn studio_term_open(handle: AppHandle, studio: State<'_, Studio>, terminals: State<'_, Terminals>, project_id: String, workspace: String, cols: u16, rows: u16, takeover: bool) -> Result<String> {
    let app = data()?;
    let dir = files::root_of(app.root(), &project(&app, &project_id)?, &workspace).map_err(text)?;
    if !takeover {
        return terminals.open(handle, &dir, cols, rows, None);
    }
    // 持有“正在执行”的锁检查并占住，和 start 的检查互斥：不会一边在执行一边被接管
    let shared = studio.0.lock().unwrap();
    if shared.running.contains(&(project_id.clone(), workspace.clone())) {
        return Err("这个需求正在执行，等它结束或先点停止，再接管".into());
    }
    terminals.open(handle, &dir, cols, rows, Some((project_id, workspace)))
}

#[tauri::command]
pub async fn studio_term_write(terminals: State<'_, Terminals>, id: String, data: String) -> Result<()> {
    terminals.write(&id, &data)
}

#[tauri::command]
pub async fn studio_term_resize(terminals: State<'_, Terminals>, id: String, cols: u16, rows: u16) -> Result<()> {
    terminals.resize(&id, cols, rows)
}

#[tauri::command]
pub async fn studio_term_close(terminals: State<'_, Terminals>, id: String) -> Result<()> {
    terminals.close(&id);
    Ok(())
}

#[tauri::command]
pub async fn studio_resumable(project_id: String, thread: String) -> Result<Vec<crewforge_studio::session::ResumeTarget>> {
    let app = data()?;
    crewforge_studio::session::resumable(&app, &project(&app, &project_id)?, &thread).map_err(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn answers_go_back_to_the_model_inside_the_tool_input() {
        let input = json!({"questions": [{"question": "语言？", "options": []}]});
        let answers = json!({"语言？": "Rust"});
        assert_eq!(
            decide("AskUserQuestion", &input, Some(Reply::Answers(answers.clone()))),
            Decision::AllowWith(json!({"questions": [{"question": "语言？", "options": []}], "answers": answers}))
        );
        // 普通工具带了答案也只是允许；拒绝和发送端丢掉都是拒绝，提问被跳过时告诉模型怎么办
        assert_eq!(decide("Bash", &input, Some(Reply::Answers(json!({})))), Decision::Allow);
        assert_eq!(decide("Bash", &input, Some(Reply::Allow)), Decision::Allow);
        assert!(matches!(decide("Bash", &input, Some(Reply::Deny)), Decision::Deny(m) if m.contains("拒绝")));
        assert!(matches!(decide("AskUserQuestion", &input, None), Decision::Deny(m) if m.contains("跳过")));
    }
}

/// 对话框粘贴或选进来的文件内容（截图、网页里复制的图片等没有路径的）存到应用数据目录的 attachments/ 下，
/// 返回绝对路径写进消息，角色用 Read 读（只读工具自动放行）。请求体是文件的原始字节，文件名放在 `x-name` 头里（encodeURIComponent 过）。
#[tauri::command]
pub async fn studio_save_attachment(request: tauri::ipc::Request<'_>) -> Result<String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("附件内容格式不对".into());
    };
    let raw = request.headers().get("x-name").and_then(|v| v.to_str().ok()).unwrap_or("");
    let name = attachment_name(&percent_decode(raw));
    let dir = data()?.root().join("attachments").join(uuid::Uuid::new_v4().simple().to_string());
    std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建附件目录：{e}"))?;
    let path = dir.join(name);
    std::fs::write(&path, bytes).map_err(|e| format!("无法保存附件：{e}"))?;
    Ok(path.display().to_string())
}

/// 剪贴板里 Finder 复制的文件：网页里拿不到真实路径，这里从系统剪贴板读文件地址。没有就返回空。
#[tauri::command]
pub async fn studio_clipboard_files() -> Result<Vec<String>> {
    const SCRIPT: &str = r#"ObjC.import("AppKit"); var a = $.NSPasteboard.generalPasteboard.readObjectsForClassesOptions($([$.NSURL]), $({"NSPasteboardURLReadingFileURLsOnlyKey": true})); var r = []; if (a && !a.isNil()) { for (var i = 0; i < a.count; i++) r.push(ObjC.unwrap(a.objectAtIndex(i).path)); } JSON.stringify(r)"#;
    let out = tokio::process::Command::new("osascript").args(["-l", "JavaScript", "-e", SCRIPT]).output().await.map_err(|e| format!("读不了剪贴板：{e}"))?;
    if !out.status.success() {
        return Err(format!("读不了剪贴板：{}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("剪贴板内容格式不对：{e}"))
}

/// 对话里显示附件图片：只读常见图片扩展名、不超过 20 MB 的文件，原样返回字节。
#[tauri::command]
pub async fn studio_read_image(path: String) -> Result<tauri::ipc::Response> {
    const IMAGE: [&str; 9] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "heic", "tif", "tiff"];
    let p = PathBuf::from(&path);
    let ext = p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
    if !p.is_absolute() || !IMAGE.contains(&ext.as_str()) {
        return Err("不是图片附件".into());
    }
    let meta = std::fs::metadata(&p).map_err(|e| format!("图片读不了：{e}"))?;
    if meta.len() > 20 * 1024 * 1024 {
        return Err("图片太大，不显示".into());
    }
    let bytes = std::fs::read(&p).map_err(|e| format!("图片读不了：{e}"))?;
    Ok(tauri::ipc::Response::new(bytes))
}

/// 附件文件名：去掉路径分隔和控制字符，空的用“附件”。
fn attachment_name(raw: &str) -> String {
    let n: String = raw.chars().filter(|c| !c.is_control()).map(|c| if c == '/' || c == '\\' || c == ':' { '-' } else { c }).collect();
    let n = n.trim().trim_start_matches('.').to_string();
    if n.is_empty() { "附件".into() } else { n }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod attachment_tests {
    use super::*;

    #[test]
    fn 附件名去掉路径并解码() {
        assert_eq!(attachment_name(&percent_decode("%E6%88%AA%E5%9B%BE.png")), "截图.png");
        assert_eq!(attachment_name("../../etc/passwd"), "-..-etc-passwd");
        assert_eq!(attachment_name(""), "附件");
        assert_eq!(percent_decode("a%2"), "a%2");
    }
}
