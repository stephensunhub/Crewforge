//! 新版（文件存储 + 角色会话）的命令：薄封装，业务在 crewforge-studio。
//! 流程在后台执行，进展通过 `studio://changed` 事件通知界面重新读取。

use crewforge_core::provider::claude::{AgentEvent, ApprovalRequest, Decision};
use crewforge_store::app::{AppData, Company, Project};
use crewforge_studio::flow::{self, Observer, Summary, View};
use crewforge_studio::role::Role;
use crewforge_studio::session::Approver;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, State};
use tokio::sync::oneshot;

const ACTIVITY_KEEP: usize = 60;

#[derive(Clone, Serialize)]
pub struct Approval {
    id: String,
    project_id: String,
    requirement: String,
    role: &'static str,
    tool: String,
    input: serde_json::Value,
    reason: String,
}

#[derive(Default)]
struct Shared {
    /// 正在执行的（项目, 需求）
    running: HashSet<(String, String)>,
    activity: HashMap<(String, String), Vec<String>>,
    approvals: HashMap<String, (Approval, oneshot::Sender<bool>)>,
}

#[derive(Default, Clone)]
pub struct Studio(Arc<Mutex<Shared>>);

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
        let (sender, receiver) = oneshot::channel();
        let approval = Approval {
            id: uuid::Uuid::new_v4().to_string(),
            project_id: self.project_id.clone(),
            requirement: self.requirement.clone(),
            role: role.name(),
            tool: request.tool_name.clone(),
            input: request.input.clone(),
            reason: reason.to_string(),
        };
        self.studio.0.lock().unwrap().approvals.insert(approval.id.clone(), (approval, sender));
        self.notify();
        // 发送端被丢掉（应用在退出）按拒绝处理
        match receiver.await {
            Ok(true) => Decision::Allow,
            _ => Decision::Deny("人类拒绝了该操作".into()),
        }
    }
}

enum Action {
    Advance,
    Approve,
    Revise(Role, String),
}

type Result<T> = std::result::Result<T, String>;

fn text(e: anyhow::Error) -> String {
    format!("{e:#}")
}

fn data() -> Result<AppData> {
    AppData::default_root().and_then(AppData::open).map_err(text)
}

fn project(app: &AppData, id: &str) -> Result<Project> {
    app.projects().map_err(text)?.into_iter().find(|p| p.id == id).ok_or_else(|| format!("项目不存在：{id}"))
}

/// 在后台跑一段流程；同一需求同时只跑一个。
fn start(handle: AppHandle, studio: Studio, project_id: String, requirement: String, action: Action) -> Result<()> {
    let mut app = data()?;
    let target = project(&app, &project_id)?;
    let key = (project_id.clone(), requirement.clone());
    if !studio.0.lock().unwrap().running.insert(key.clone()) {
        return Err("这个需求正在执行中".into());
    }
    let host = Host { studio, handle, project_id, requirement };
    host.notify();
    tauri::async_runtime::spawn(async move {
        let id = host.requirement.clone();
        let result = match action {
            Action::Advance => flow::advance(&mut app, &target, &id, &host, &host).await,
            Action::Approve => flow::approve(&mut app, &target, &id, &host, &host).await,
            Action::Revise(role, comment) => flow::revise(&mut app, &target, &id, role, &comment, &host, &host).await,
        };
        // 失败原因已经记进事件，页面从那里读；这里只补一行动态
        if let Err(e) = result {
            host.note(format!("停下了：{e:#}"));
        }
        let mut shared = host.studio.0.lock().unwrap();
        shared.running.remove(&key);
        shared.approvals.retain(|_, (a, _)| (a.project_id.clone(), a.requirement.clone()) != key);
        drop(shared);
        host.notify();
    });
    Ok(())
}

#[derive(Serialize)]
pub struct Overview {
    companies: Vec<Company>,
    projects: Vec<Project>,
    approvals: Vec<Approval>,
    /// 正在执行的 [项目, 需求]
    running: Vec<(String, String)>,
}

#[derive(Serialize)]
pub struct Detail {
    view: View,
    running: bool,
    activity: Vec<String>,
}

#[tauri::command]
pub async fn studio_overview(studio: State<'_, Studio>) -> Result<Overview> {
    let app = data()?;
    let shared = studio.0.lock().unwrap();
    Ok(Overview {
        companies: app.companies().map_err(text)?,
        projects: app.projects().map_err(text)?,
        approvals: shared.approvals.values().map(|(a, _)| a.clone()).collect(),
        running: shared.running.iter().cloned().collect(),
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
pub async fn studio_create_project(company_id: String, name: String, description: String, path: String) -> Result<Project> {
    data()?.create_project(&company_id, &name, &description, &PathBuf::from(path)).map_err(text)
}

#[tauri::command]
pub async fn studio_requirements(project_id: String) -> Result<Vec<Summary>> {
    let app = data()?;
    flow::list(app.root(), &project(&app, &project_id)?).map_err(text)
}

#[tauri::command]
pub async fn studio_requirement(studio: State<'_, Studio>, project_id: String, requirement: String) -> Result<Detail> {
    let app = data()?;
    let view = flow::view(&app, &project(&app, &project_id)?, &requirement).map_err(text)?;
    let key = (project_id, requirement);
    let shared = studio.0.lock().unwrap();
    Ok(Detail { view, running: shared.running.contains(&key), activity: shared.activity.get(&key).cloned().unwrap_or_default() })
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

#[tauri::command]
pub async fn studio_approve(handle: AppHandle, studio: State<'_, Studio>, project_id: String, requirement: String) -> Result<()> {
    start(handle, studio.inner().clone(), project_id, requirement, Action::Approve)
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
pub async fn studio_respond_approval(handle: AppHandle, studio: State<'_, Studio>, id: String, allow: bool) -> Result<()> {
    let entry = studio.0.lock().unwrap().approvals.remove(&id);
    let (_, sender) = entry.ok_or("这个审批已经处理过或失效了")?;
    // 接收端不在了说明那次执行已经结束
    let _ = sender.send(allow);
    let _ = handle.emit("studio://changed", ());
    Ok(())
}
