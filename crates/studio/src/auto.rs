//! 自动推进：项目打开开关后，需求按编号一个接一个往下走，直到需要人。
//!
//! 只做原来要人点的“继续”：设计、写用例+测试、复核、实现、测试。拆任务之前（相当于通过设计、用例和测试）、待审、任务阻塞、上次停在错误上时都停下等人。
//! 一次推进最多调用模型 `max_calls` 次；开关和上限在应用数据目录的 autopilot.toml。

use crate::flow::{self, Observer};
use crate::implement;
use crate::role::Role;
use crate::session::Approver;
use anyhow::{Context, Result, bail};
use crewforge_engine::provider::claude::AgentEvent;
use crewforge_store::app::{AppData, Project};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

const FILE: &str = "autopilot.toml";

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    /// 一次推进最多调用几次模型，0 表示不限
    pub max_calls: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self { enabled: false, max_calls: 20 }
    }
}

fn load_all(data_root: &Path) -> Result<BTreeMap<String, Config>> {
    let path = data_root.join(FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text).with_context(|| format!("{} 格式有误", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e).with_context(|| format!("无法读取 {}", path.display())),
    }
}

pub fn config(data_root: &Path, project_id: &str) -> Result<Config> {
    Ok(load_all(data_root)?.remove(project_id).unwrap_or_default())
}

pub fn set_config(data_root: &Path, project_id: &str, config: Config) -> Result<()> {
    let mut all = load_all(data_root)?;
    all.insert(project_id.to_string(), config);
    std::fs::create_dir_all(data_root)?;
    let tmp = data_root.join(format!("{FILE}.tmp"));
    std::fs::write(&tmp, toml::to_string_pretty(&all)?)?;
    std::fs::rename(&tmp, data_root.join(FILE)).with_context(|| format!("无法写入 {FILE}"))
}

/// 打开了开关的项目（应用启动时接着做）。
pub fn enabled_projects(app: &AppData) -> Result<Vec<Project>> {
    let all = load_all(app.root())?;
    Ok(app.projects()?.into_iter().filter(|p| all.get(&p.id).is_some_and(|c| c.enabled)).collect())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Advance,
    Implement,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Next {
    Run { requirement: String, action: Action },
    /// 编号最小的未完成需求在等人
    Wait { requirement: String, reason: String },
    /// 没有未完成的需求
    Idle,
}

/// 下一步做什么：看编号最小的未完成需求。
pub fn next(app: &AppData, project: &Project) -> Result<Next> {
    let Some(found) = flow::list(app.root(), project)?.into_iter().find(|r| !flow::finished(&r.status)) else {
        return Ok(Next::Idle);
    };
    let wait = |reason: String| Ok(Next::Wait { requirement: found.id.clone(), reason });
    match found.status.as_str() {
        flow::SPLIT => return wait("等你点继续：拆任务（相当于通过设计、用例和测试）".into()),
        flow::MERGE_REVIEW => return wait("等你看改动".into()),
        flow::CONFIRM_SPLIT => return wait("等你确认要不要拆需求".into()),
        _ => {}
    }
    let view = flow::view(app, project, &found.id)?;
    if let Some(task) = view.tasks.iter().find(|t| t.state == "阻塞") {
        return wait(format!("任务 {} 阻塞，等你决定", task.id));
    }
    // 出过错的不自动重试，免得反复花额度；人点“继续”后再接着推进
    if !view.error.is_empty() {
        return wait(format!("上次停下了：{}", view.error.lines().next().unwrap_or_default()));
    }
    let action = match found.status.as_str() {
        flow::READY | flow::BUILDING | flow::TEST => Action::Implement,
        flow::DESIGN | flow::REVIEW | flow::CASES => Action::Advance,
        other => return wait(format!("不认识的状态“{other}”")),
    };
    Ok(Next::Run { requirement: found.id, action })
}

/// 给一次推进计数：每次启动模型前扣一次，开关中途关掉也在这里停。
struct Metered<'a> {
    inner: &'a dyn Observer,
    data_root: &'a Path,
    project_id: &'a str,
    used: &'a AtomicU32,
}

impl Observer for Metered<'_> {
    fn event(&self, role: Role, event: &AgentEvent) {
        self.inner.event(role, event)
    }

    fn changed(&self) {
        self.inner.changed()
    }

    fn allow_call(&self) -> Result<()> {
        let config = config(self.data_root, self.project_id)?;
        if !config.enabled {
            bail!("自动推进已关闭");
        }
        if config.max_calls > 0 && self.used.load(Ordering::SeqCst) >= config.max_calls {
            bail!("本次自动推进的 {} 次调用用完了", config.max_calls);
        }
        self.used.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// 宿主按需求提供审批和进度回调，并记下哪个需求在执行。
pub trait Hosts {
    type Host: Approver + Observer;
    /// 这个需求别处正在执行时返回 None。
    fn begin(&self, requirement: &str) -> Option<Self::Host>;
    fn end(&self, requirement: &str, host: Self::Host);
}

/// 一次推进停下时的情况。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Stop {
    /// 停在哪个需求上；全部做完时为空
    pub requirement: String,
    pub reason: String,
    pub calls: u32,
}

/// 推进到需要人为止。停下的原因记进事件。
pub async fn run<H: Hosts>(app: &mut AppData, project: &Project, hosts: &H) -> Result<Stop> {
    let used = AtomicU32::new(0);
    let root = app.root().to_path_buf();
    let mut previous = None;
    let (requirement, reason) = loop {
        if !config(&root, &project.id)?.enabled {
            break (String::new(), "自动推进已关闭".to_string());
        }
        let (requirement, action) = match next(app, project)? {
            Next::Run { requirement, action } => (requirement, action),
            Next::Wait { requirement, reason } => break (requirement, reason),
            Next::Idle => break (String::new(), "没有未完成的需求".to_string()),
        };
        let status = |app: &AppData| flow::view(app, project, &requirement).map(|v| (v.summary.status, v.tasks.iter().filter(|t| t.state == "完成").count()));
        // 做过一步却没有任何进展时停下，避免原地打转
        let here = (requirement.clone(), status(app)?);
        if previous.as_ref() == Some(&here) {
            break (requirement, "执行后状态没有变化".to_string());
        }
        previous = Some(here);
        let Some(host) = hosts.begin(&requirement) else {
            break (requirement, "这个需求正在别处执行，或被终端接管".to_string());
        };
        let metered = Metered { inner: &host, data_root: &root, project_id: &project.id, used: &used };
        let result = match action {
            Action::Advance => flow::advance(app, project, &requirement, &host, &metered).await,
            Action::Implement => implement::run(app, project, &requirement, &host, &metered).await,
        };
        hosts.end(&requirement, host);
        if let Err(e) = result {
            break (requirement, format!("{e:#}").lines().next().unwrap_or_default().to_string());
        }
    };
    let stop = Stop { requirement, reason, calls: used.load(Ordering::SeqCst) };
    app.append_event("auto_stopped", Some(&project.id), json!({"requirement": stop.requirement, "reason": stop.reason, "calls": stop.calls}))?;
    Ok(stop)
}

/// 最近一次推进停下的情况。
pub fn last_stop(app: &AppData, project_id: &str) -> Result<Option<Stop>> {
    Ok(app.events()?.events.into_iter().rev().find(|e| e.kind == "auto_stopped" && e.project_id.as_deref() == Some(project_id)).map(|e| Stop {
        requirement: e.data["requirement"].as_str().unwrap_or_default().into(),
        reason: e.data["reason"].as_str().unwrap_or_default().into(),
        calls: e.data["calls"].as_u64().unwrap_or(0) as u32,
    }))
}
