//! 会话页：把项目里所有 agent 会话列出来（需求、任务、对话、架构会话里的每一个），活跃的在最上面。
//! 数据全部来自事件（`session_ready`、`run_started`、`run_finished`、`run_failed`），不另存。

use crate::flow;
use crate::role::Role;
use crate::transcript::Entry;
use anyhow::{Context, Result};
use crewforge_store::app::{AppData, Event, Project};
use serde::Serialize;
use std::collections::HashMap;

/// 会话页最多带上最近多少条操作明细；说过的话不限
const KEEP: usize = 1000;

/// 一次执行（会话里的一轮）。
#[derive(Debug, Clone, Serialize)]
pub struct Run {
    pub at: i64,
    pub purpose: String,
    /// 给它的指示的第一行
    pub instruction: String,
    pub resumed: bool,
    /// 跑完了；还在跑或中途断了是 false
    pub finished: bool,
    pub failed: bool,
    pub error: String,
    pub changed: Vec<String>,
    pub cost_usd: f64,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Session {
    pub id: String,
    pub role: String,
    pub role_name: String,
    pub engine: String,
    pub model: String,
    /// 需求 | 任务 | 对话 | 架构 | 整理 | AI 测试 | 导入 | 准备（已取消的旧功能）
    pub kind: String,
    /// 执行对象：001、001-2、v1、arch
    pub target: String,
    /// 关联的需求编号；对话和架构会话没有
    pub requirement: String,
    pub requirement_name: String,
    pub requirement_status: String,
    pub read_only: bool,
    /// 对话最近一次在修哪个 bug；不是在修 bug 是空
    pub bug: String,
    /// 正在执行
    pub active: bool,
    pub last_at: i64,
    pub cost_usd: f64,
    /// 改过的文件（各轮合起来）
    pub changed: Vec<String>,
    pub runs: Vec<Run>,
}

fn kind_of(target: &str) -> &'static str {
    if target == crate::session::ARCH {
        "架构"
    } else if target == crate::session::REVIEW {
        "整理"
    } else if target == crate::session::AI_TEST {
        "AI 测试"
    } else if target == crate::session::IMPORT || target == crate::session::IMPORT_CHECK {
        "导入"
    } else if target == "prepare" {
        // 已经取消的旧“项目准备”功能留下的会话
        "准备"
    } else if target.strip_prefix('v').is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())) {
        "对话"
    } else if target.contains('-') {
        "任务"
    } else {
        "需求"
    }
}

/// Codex 和 Antigravity 自己分配会话编号：开始时记的是我们生成的编号，会话建好后才换成它给的，结束也记它给的。
/// 把开始的那条也换过去，否则会多出一个永远没结束的会话。同一对象的同一角色不会同时跑两次。
fn unify_ids(events: &mut [Event]) {
    let mut started: HashMap<(String, String, String), usize> = HashMap::new();
    for i in 0..events.len() {
        let e = &events[i];
        let text = |key: &str| e.data[key].as_str().unwrap_or_default().to_string();
        let key = (e.project_id.clone().unwrap_or_default(), text("target"), text("role"));
        match e.kind.as_str() {
            "run_started" => {
                started.insert(key, i);
            }
            "session_ready" => {
                if let Some(at) = started.remove(&key) {
                    let id = e.data["session_id"].clone();
                    events[at].data["session_id"] = id;
                }
            }
            _ => {}
        }
    }
}

/// 这个会话说过的话：从它所在对象的执行记录里，挑出它自己各轮的部分。
pub fn transcript(app: &AppData, project: &Project, id: &str) -> Result<Vec<Entry>> {
    /// 执行记录紧跟在“开始执行”事件后面写，差几毫秒；放宽一些
    const NEAR: i64 = 10_000;
    let session = list(app, project, &[])?.into_iter().find(|s| s.id == id).with_context(|| format!("没有这个会话：{id}"))?;
    let thread = session.target.split('-').next().unwrap_or_default();
    let mut mine = false;
    let mut found = Vec::new();
    for entry in crate::spent::transcript(app, &project.id, thread, usize::MAX)? {
        match entry.kind.as_str() {
            "run_start" => mine = entry.role == session.role && session.runs.iter().any(|r| (0..NEAR).contains(&(entry.at - r.at))),
            // 系统检查不属于哪个会话
            "check_start" | "check_end" => mine = false,
            _ => {}
        }
        if mine {
            found.push(entry);
        }
    }
    Ok(crate::transcript::recent(found, KEEP))
}

/// `running`：现在正在执行的对象（需求编号、对话编号、架构会话的 "arch"）。
pub fn list(app: &AppData, project: &Project, running: &[String]) -> Result<Vec<Session>> {
    let summaries: HashMap<String, flow::Summary> = flow::list(app.root(), project)?.into_iter().map(|s| (s.id.clone(), s)).collect();
    let mut by_id: HashMap<String, Session> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut events = app.events()?.events;
    crate::spent::per_run(&mut events);
    unify_ids(&mut events);
    // 对话 → 你最近一次说话是不是交给它修 bug（点“修复”先记 bug，再替你把话发出去）
    let (mut handed, mut fixing): (HashMap<String, String>, HashMap<String, String>) = Default::default();
    for e in events.into_iter().filter(|e| e.project_id.as_deref() == Some(project.id.as_str())) {
        let chat = e.data["chat"].as_str().unwrap_or_default();
        if e.kind == "vibe_deleted" {
            // 对话删了，它的会话也不再列
            by_id.retain(|_, s| s.target != chat);
        } else if e.kind == "bug_fixing" {
            handed.insert(chat.into(), e.data["bug"].as_str().unwrap_or_default().into());
        } else if e.kind == "vibe_message" && e.data["from"] == "人" {
            fixing.insert(chat.into(), handed.remove(chat).unwrap_or_default());
        }
        if !matches!(e.kind.as_str(), "session_ready" | "run_started" | "run_finished" | "run_failed") {
            continue;
        }
        let d = &e.data;
        let Some(id) = d["session_id"].as_str().filter(|s| !s.is_empty()) else { continue };
        let target = d["target"].as_str().unwrap_or_default().to_string();
        if !by_id.contains_key(id) {
            let kind = kind_of(&target);
            let requirement = if matches!(kind, "需求" | "任务") { target.split('-').next().unwrap_or_default().to_string() } else { String::new() };
            let found = summaries.get(&requirement);
            let role = d["role"].as_str().unwrap_or_default().to_string();
            by_id.insert(
                id.to_string(),
                Session {
                    id: id.to_string(),
                    role_name: Role::parse(&role).map(|r| r.name().to_string()).unwrap_or_else(|_| role.clone()),
                    role,
                    engine: d["engine"].as_str().unwrap_or_default().into(),
                    model: d["model"].as_str().unwrap_or_default().into(),
                    kind: kind.into(),
                    target,
                    requirement_name: found.map(|s| s.name.clone()).unwrap_or_default(),
                    requirement_status: found.map(|s| s.status.clone()).unwrap_or_default(),
                    requirement,
                    read_only: d["read_only"] == true,
                    bug: String::new(),
                    active: false,
                    last_at: e.at,
                    cost_usd: 0.0,
                    changed: Vec::new(),
                    runs: Vec::new(),
                },
            );
            order.push(id.to_string());
        }
        let session = by_id.get_mut(id).expect("刚插入");
        session.last_at = session.last_at.max(e.at);
        if e.kind == "run_started" {
            session.bug = fixing.get(&session.target).cloned().unwrap_or_default();
        }
        match e.kind.as_str() {
            "run_started" => session.runs.push(Run {
                at: e.at,
                purpose: d["purpose"].as_str().unwrap_or_default().into(),
                instruction: d["instruction"].as_str().unwrap_or_default().trim().lines().next().unwrap_or_default().chars().take(120).collect(),
                resumed: d["resumed"] == true,
                finished: false,
                failed: false,
                error: String::new(),
                changed: Vec::new(),
                cost_usd: 0.0,
                duration_ms: 0,
            }),
            "run_finished" | "run_failed" => {
                // 结束事件属于这个会话最近一次还没结束的执行
                if let Some(run) = session.runs.iter_mut().rev().find(|r| !r.finished) {
                    run.finished = true;
                    run.failed = e.kind == "run_failed" || d["is_error"] == true;
                    run.error = d["error"].as_str().unwrap_or_default().chars().take(200).collect();
                    run.changed = d["changed"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
                    run.cost_usd = d["cost_usd"].as_f64().unwrap_or(0.0);
                    run.duration_ms = d["duration_ms"].as_u64().unwrap_or(0);
                    session.cost_usd += run.cost_usd;
                    for f in &run.changed {
                        if !session.changed.contains(f) {
                            session.changed.push(f.clone());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let mut sessions: Vec<Session> = order.into_iter().filter_map(|id| by_id.remove(&id)).collect();
    for s in &mut sessions {
        let key = s.target.split('-').next().unwrap_or_default();
        // 最近一轮还没结束，并且这个对象现在确实在执行（应用中途退出留下的不算）
        s.active = s.runs.last().is_some_and(|r| !r.finished) && running.iter().any(|r| r == key);
        // 太多时留最近的
        if s.runs.len() > 60 {
            s.runs.drain(..s.runs.len() - 60);
        }
    }
    // 活跃的在最上面，其余按最近活动排
    sessions.sort_by(|a, b| b.active.cmp(&a.active).then(b.last_at.cmp(&a.last_at)));
    Ok(sessions)
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_numbered_targets_belong_to_a_requirement() {
        let kinds = ["012", "012-3", "v5", "arch", "review", "aitest", "import", "importcheck"].map(super::kind_of);
        assert_eq!(kinds, ["需求", "任务", "对话", "架构", "整理", "AI 测试", "导入", "导入"]);
    }
}
