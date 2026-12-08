//! 角色交接：把项目里的某个角色（比如负责人）从一个员工交给另一个。
//!
//! 典型场景：Ollama 效率低，把负责人换成云模型。流程分两步：
//! 1. **准备**（`handover_prepare`）：系统整理项目当前的状态快照（计划、进行中的任务、待处理的议题和行动项、最近的决定、批次状态），
//!    再让原员工续着自己在这个项目里的会话写一份交接摘要（可选，本地模型上要几分钟，最长等 5 分钟，超时就只用快照）。
//!    人可以看、可以改摘要。
//! 2. **执行**（`handover_execute`）：新人接任角色；原员工保留为开发或移出项目；可选把原员工名下还没开始的条目和行动项一并交给新人；
//!    原员工负责的议题、进行中的会议的主持人转给新人；摘要存成一次性说明，新人下一次被调用时放在提示词最前面（用完即清），
//!    同时记一条项目记忆和一条事件留档。
//!
//! 原员工在这个项目里有进行中的任务时不拦着：交接时自动放弃它（改动保存为 WIP 提交、分支保留，对应的计划条目回到待开始），
//! 并把任务、分支和改动了哪些文件写进给新人的说明，新人可以从那个分支的 WIP 提交接着做。
//! 交接负责人时，还会留一个标记：新负责人在下一个批次开始时做一次「接手复盘」（`AdjustTrigger::Takeover`）——给没定级的条目补等级、
//! 按各人的能力上限重新分配还没开始的条目，只做这一次。
//! 项目的自主推进在运行时由命令层拦住（先暂停或停止）。

use crate::db::{Db, Employee, PROJECT_ROLES, now_ms};
use crate::memory::{MemoryFilter, NewMemory};
use crate::orchestrator::Orchestrator;
use anyhow::{Context, Result, bail};
use rusqlite::params;
use serde::Serialize;
use serde_json::json;

/// 让原员工写摘要最长等多久。
pub const SUMMARY_TIMEOUT_SECS: u64 = 300;

pub fn role_label(role: &str) -> &'static str {
    match role { "lead" => "负责人", "developer" => "开发", "qa" => "QA", "reviewer" => "审查", "architect" => "架构师", _ => "成员" }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct HandoverPrep {
    /// 系统整理的状态快照
    pub snapshot: String,
    /// 原员工自己写的摘要；没要、写不出来或超时是 None
    pub model_summary: Option<String>,
    /// 需要你知道的提醒（新人的能力上限比原员工低、新人连的是本地模型、原员工还有没开始的活等）
    pub warnings: Vec<String>,
    /// 摘要没写出来的原因（用户选了要但没成）
    pub summary_note: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct HandoverReport {
    pub from: String,
    pub to: String,
    pub role: String,
    pub moved_plan_items: usize,
    pub moved_actions: usize,
    /// 改回未指定的（计划条目，行动项）
    pub unassigned_plan_items: usize,
    pub unassigned_actions: usize,
    pub moved_issues: usize,
    pub moved_meetings: usize,
    /// 交接时自动放弃的进行中任务（任务、分支）
    pub abandoned: Vec<String>,
    pub warnings: Vec<String>,
}

/// 把员工的岗位（职称，自由文本）归成一类，交接只能在同一类里进行。
/// 关键字和顺序要与界面 `CompanyView.tsx` 里的 `ROLE_GROUPS` 保持一致。
pub fn role_group(title: &str) -> &'static str {
    const GROUPS: [(&str, &[&str]); 5] = [
        ("架构", &["架构", "architect", "cto"]),
        ("测试", &["qa", "测试", "质检", "test"]),
        ("评审", &["评审", "review"]),
        ("负责人 / 管理", &["负责人", "经理", "主管", "组长", "lead", "manager"]),
        ("开发", &["开发", "工程师", "程序", "developer", "engineer", "dev"]),
    ];
    let t = title.to_lowercase();
    GROUPS.iter().find(|(_, keys)| keys.iter().any(|k| t.contains(k))).map(|(g, _)| *g).unwrap_or("其他")
}

fn note_key(project_id: &str, employee_id: &str) -> String { format!("handover_note:{project_id}:{employee_id}") }
fn takeover_key(project_id: &str) -> String { format!("takeover_review:{project_id}") }

impl Db {
    /// 取走（并清掉）留给这位员工的一次性交接说明。
    pub fn take_handover_note(&self, project_id: &str, employee_id: &str) -> Option<String> {
        let key = note_key(project_id, employee_id);
        let v = self.get_setting(&key).ok().flatten().filter(|v| !v.trim().is_empty())?;
        let _ = self.set_setting(&key, "");
        Some(v)
    }

    /// 能接手 `from_id` 的人：和 TA 同一类岗位（见 `role_group`）、没归档、不是顾问。
    pub fn handover_candidates(&self, from_id: &str) -> Result<Vec<Employee>> {
        let from = self.employee_by_id(from_id)?.context("原员工不存在")?;
        let g = role_group(&from.role);
        Ok(self.list_employees()?.into_iter().filter(|e| e.id != from_id && !e.archived && e.role != "guest" && e.company_id == from.company_id && role_group(&e.role) == g).collect())
    }

    /// 交接前的检查：返回（原员工，新员工）。
    pub fn check_handover(&self, project_id: &str, from_id: &str, to_id: &str, role: &str) -> Result<(Employee, Employee)> {
        if !PROJECT_ROLES.contains(&role) { bail!("未知的项目角色：{role}"); }
        let project = self.get_project(project_id)?.context("项目不存在")?;
        if project.status != "active" { bail!("项目已归档"); }
        if from_id == to_id { bail!("不能交接给自己"); }
        let from = self.employee_by_id(from_id)?.context("原员工不存在")?;
        let to = self.employee_by_id(to_id)?.context("新员工不存在")?;
        if to.company_id != project.company_id { bail!("{} 属于另一家公司，不能接手这个项目", to.name); }
        if to.archived || to.role == "guest" { bail!("{} 已归档或是顾问，不能接任角色", to.name); }
        if role_group(&to.role) != role_group(&from.role) {
            bail!("{} 的岗位是「{}」，和 {}（{}）不是同一类，角色只能交接给同岗位的人", to.name, to.role, from.name, from.role);
        }
        let held = self.list_members(project_id)?.into_iter().find(|m| m.employee_id == from_id).map(|m| m.role);
        if held.as_deref() != Some(role) { bail!("{} 在这个项目里不是「{}」", from.name, role_label(role)); }
        Ok((from, to))
    }

    /// 系统整理的状态快照（只读数据库，不调用模型）。
    pub fn handover_snapshot(&self, project_id: &str, from_id: &str, role: &str) -> Result<String> {
        let project = self.get_project(project_id)?.context("项目不存在")?;
        let from = self.employee_by_id(from_id)?.context("员工不存在")?;
        let mut s = format!("项目「{}」，{} 交出的角色：{}。\n", project.name, from.name, role_label(role));
        if !project.goal.trim().is_empty() {
            s.push_str(&format!("\n【项目目标】\n{}\n", project.goal.trim().chars().take(800).collect::<String>()));
        }
        let view = self.plan_view(project_id)?;
        let c = &view.counts;
        s.push_str(&format!("\n【计划】完成 {}%：已完成 {}、进行中 {}、待开始 {}、已阻塞 {}、待确认 {}\n", view.percent_done, c.done, c.in_progress, c.planned, c.blocked, c.proposed));
        let line = |i: &crate::plan::PlanItem| format!("- {}{}《{}》→ {}{}\n", crate::plan::status_label(&i.status), if i.level > 0 { format!(" L{}", i.level) } else { String::new() }, i.title.chars().take(60).collect::<String>(),
            i.assignee_name.clone().unwrap_or_else(|| "未指定".into()), if i.note.is_empty() { String::new() } else { format!("（{}）", i.note.chars().take(60).collect::<String>()) });
        for i in view.items.iter().filter(|i| matches!(i.status.as_str(), "in_progress" | "blocked")).take(8) { s.push_str(&line(i)); }
        let planned: Vec<_> = view.items.iter().filter(|i| i.status == "planned").collect();
        for i in planned.iter().take(8) { s.push_str(&line(i)); }
        if planned.len() > 8 { s.push_str(&format!("- ……还有 {} 个待开始的条目\n", planned.len() - 8)); }
        let mine = view.items.iter().filter(|i| i.assignee_id.as_deref() == Some(from_id) && matches!(i.status.as_str(), "proposed" | "planned" | "blocked")).count();
        s.push_str(&format!("{} 名下还没开始的条目：{} 个\n", from.name, mine));

        let issues = self.list_issues(project_id)?;
        let open: Vec<_> = issues.iter().filter(|i| matches!(i.status.as_str(), "open" | "discussing" | "pending_decision")).collect();
        s.push_str(&format!("\n【议题】还没结论的 {} 个\n", open.len()));
        for i in open.iter().take(5) { s.push_str(&format!("- 《{}》（{}）\n", i.title.chars().take(60).collect::<String>(), i.status)); }
        let (open_actions, working): (i64, i64) = {
            let conn = self.conn.lock().unwrap();
            (conn.query_row("SELECT COUNT(*) FROM action_items WHERE project_id = ?1 AND status = 'open'", [project_id], |r| r.get(0))?,
             conn.query_row("SELECT COUNT(*) FROM action_items WHERE project_id = ?1 AND status = 'working'", [project_id], |r| r.get(0))?)
        };
        s.push_str(&format!("【行动项】待处理 {open_actions}，处理中 {working}\n"));

        let decisions: Vec<_> = self.list_memories(&MemoryFilter { layer: Some("project".into()), project_id: Some(project_id.into()), ..Default::default() })?
            .into_iter().filter(|m| m.kind == "decision" && m.status != "expired").take(5).collect();
        if !decisions.is_empty() {
            s.push_str("\n【最近的决定】\n");
            for m in decisions { s.push_str(&format!("- {}：{}\n", m.title.chars().take(50).collect::<String>(), m.content.chars().take(100).collect::<String>().replace('\n', " "))); }
        }
        if let Some(r) = self.latest_autopilot_run(project_id)? {
            s.push_str(&format!("\n【自主推进】最近一个批次：{}{}\n", r.status, if r.reason.is_empty() { String::new() } else { format!("（{}）", r.reason.chars().take(80).collect::<String>()) }));
        }
        Ok(s)
    }

    /// 新负责人在下一个批次开始时是否要做「接手复盘」：标记是给这位负责人留的才算，取走后清掉（只做一次）。
    pub fn take_takeover_review(&self, project_id: &str, lead_id: &str) -> bool {
        let key = takeover_key(project_id);
        let marked = self.get_setting(&key).ok().flatten().unwrap_or_default();
        if marked.is_empty() { return false; }
        let _ = self.set_setting(&key, "");
        marked == lead_id
    }

    /// 把一个员工在项目里还没开始的活改回「未指定」（备注写明原因），由自主推进按等级和能力重新分配。
    fn unassign_unstarted_work(&self, project_id: &str, from_id: &str) -> Result<(usize, usize)> {
        let name = self.employee_by_id(from_id)?.map(|e| e.name).unwrap_or_default();
        let msg = format!("原负责人 {name} 交接了角色，改回未指定，由负责人按等级和能力分配");
        let ids = self.unstarted_item_ids(project_id, from_id)?;
        let (plans, actions) = {
            let conn = self.conn.lock().unwrap();
            let plans = conn.execute("UPDATE plan_items SET assignee_id = NULL, updated_at = ?3, note = CASE WHEN note = '' THEN ?4 ELSE note || '；' || ?4 END WHERE project_id = ?1 AND assignee_id = ?2 AND status IN ('proposed','planned','blocked')", params![project_id, from_id, now_ms(), msg])?;
            let actions = conn.execute("UPDATE action_items SET assignee_id = NULL WHERE project_id = ?1 AND assignee_id = ?2 AND status = 'open'", params![project_id, from_id])?;
            (plans, actions)
        };
        // 记进排期历史：排期表上能看到这些条目是因为交接才换了人
        for id in &ids { let _ = self.record_schedule(project_id, id, "交接改派", "交接改派", &format!("{name} → 未指定"), None); }
        Ok((plans, actions))
    }

    /// 把一个员工在项目里还没开始的活（计划条目、待处理行动项）交给另一个人。返回（条目数，行动项数）。
    fn move_unstarted_work(&self, project_id: &str, from_id: &str, to_id: &str) -> Result<(usize, usize)> {
        let name_of = |id: &str| self.employee_by_id(id).ok().flatten().map(|e| e.name).unwrap_or_default();
        let (from_name, to_name) = (name_of(from_id), name_of(to_id));
        let ids = self.unstarted_item_ids(project_id, from_id)?;
        let (plans, actions) = {
            let conn = self.conn.lock().unwrap();
            let plans = conn.execute("UPDATE plan_items SET assignee_id = ?3, updated_at = ?4 WHERE project_id = ?1 AND assignee_id = ?2 AND status IN ('proposed','planned','blocked')", params![project_id, from_id, to_id, now_ms()])?;
            let actions = conn.execute("UPDATE action_items SET assignee_id = ?3 WHERE project_id = ?1 AND assignee_id = ?2 AND status = 'open'", params![project_id, from_id, to_id])?;
            (plans, actions)
        };
        for id in &ids { let _ = self.record_schedule(project_id, id, "交接改派", "交接改派", &format!("{from_name} → {to_name}"), None); }
        Ok((plans, actions))
    }

    fn unstarted_item_ids(&self, project_id: &str, from_id: &str) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT id FROM plan_items WHERE project_id = ?1 AND assignee_id = ?2 AND status IN ('proposed','planned','blocked')")?;
        let rows = stmt.query_map(params![project_id, from_id], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}


impl Orchestrator {
    /// 原员工在这个项目里进行中的任务的说明（任务、分支、改了哪些文件）；没有返回 None。
    async fn active_work_note(&self, project_id: &str, from_id: &str) -> Result<Option<String>> {
        let project = self.db.get_project(project_id)?.context("项目不存在")?;
        let Some(t) = self.db.active_task(from_id, &project.path)? else { return Ok(None) };
        let files = self.ws.changed_files(std::path::Path::new(&t.worktree_path), &t.base_commit).await.unwrap_or_default();
        let stat = if files.is_empty() { "还没有改动".to_string() } else {
            let list = files.iter().take(8).map(|f| f.path.clone()).collect::<Vec<_>>().join("、");
            format!("改动了 {} 个文件：{}{}", files.len(), list, if files.len() > 8 { " 等" } else { "" })
        };
        Ok(Some(format!("《{}》，分支 {}，{}", t.title, t.branch, stat)))
    }

    /// 准备交接：状态快照，加上（可选）让原员工自己写一份摘要。可能要几分钟，调用方负责在界面上说明。
    pub async fn handover_prepare(&self, project_id: &str, from_id: &str, to_id: &str, role: &str, ask_summary: bool) -> Result<HandoverPrep> {
        let (from, to) = self.db.check_handover(project_id, from_id, to_id, role)?;
        let project = self.db.get_project(project_id)?.context("项目不存在")?;
        let mut prep = HandoverPrep { snapshot: self.db.handover_snapshot(project_id, from_id, role)?, ..Default::default() };
        if let Some(w) = self.active_work_note(project_id, from_id).await? {
            prep.snapshot.push_str(&format!("\n【{} 手上进行中的任务（交接时会自动放弃）】\n{w}\n", from.name));
            prep.warnings.push(format!("{} 手上有进行中的任务 {w}：交接时会自动放弃（改动保存为 WIP 提交，分支保留），对应的计划条目回到「待开始」，新人可以从那个分支接着做", from.name));
        }
        // 提醒
        let (cf, ct) = (self.db.level_cap(&from)?, self.db.level_cap(&to)?);
        if ct < cf { prep.warnings.push(format!("{} 的能力上限是 {ct} 级，比 {} 的 {cf} 级低：交接后计划里高等级的活可能没人够格", to.name, from.name)); }
        if role == "lead" && to.endpoint_id.is_some() {
            prep.warnings.push(format!("{} 连的是自建端点（本地模型）：负责人要整理行动项、裁决议题、起草计划，本地模型上又慢又容易格式出错，不建议", to.name));
        }
        if role == "lead" && to.provider == "copilot" {
            prep.warnings.push(format!("{} 用的是 Copilot：负责人的工作靠 MCP 团队工具，Copilot 员工是否可用没有验证过", to.name));
        }
        // 摘要
        if ask_summary {
            let session = self.db.get_or_create_session(&from.id, &project.path)?;
            if from.provider != "claude" {
                prep.summary_note = format!("{} 用的是 {}，暂不支持让 TA 自己写摘要，只用系统整理的快照", from.name, from.provider);
            } else if !session.started {
                prep.summary_note = format!("{} 在这个项目里还没有会话（没干过活），没有可以总结的上下文", from.name);
            } else {
                let resolved = self.db.resolve_endpoint(&from)?;
                let (model, env) = match &resolved {
                    Some(r) => (Some(r.model.clone()), r.env.clone()),
                    None => (self.db.effective_model(&from.provider, &from.model, "task")?, vec![]),
                };
                let _slot = match &resolved { Some(r) => Some(crate::endpoint::acquire_slot_with(&r.endpoint, &from.id, 0).await), None => None };
                let prompt = format!("[系统提示] 你在项目「{}」里担任{}，现在要把这个角色交接给 {}。请不要调用任何工具，直接写一份交接摘要，600 字以内，包含：\n\
                    ① 你现在在推进什么、做到哪了；② 已经做出的关键决定和原因；③ 还没决定或待处理的事，以及你的倾向；④ 你对计划、人员、风险的判断；⑤ 接手后第一件事建议做什么。\n只写事实，不要客套。",
                    project.name, role_label(role), to.name);
                match crate::runner::ask_session_once(&from, &self.program, std::path::Path::new(&project.path), &session.id, model.as_deref(), env, &prompt, SUMMARY_TIMEOUT_SECS, 2000).await {
                    Some(t) => prep.model_summary = Some(t),
                    None => prep.summary_note = format!("{} 没能在 {} 分钟内写出摘要（超时或出错），只用系统整理的快照", from.name, SUMMARY_TIMEOUT_SECS / 60),
                }
            }
        }
        Ok(prep)
    }

    /// 执行交接。`summary` 是要留给新人的全部说明（快照 + 摘要，人可能改过）；`after` 是原员工之后的去向：`keep`（保留为开发）或 `remove`（移出项目）；
    /// `move_work` 为 true 时，原员工名下还没开始的条目和行动项一并交给新人。
    pub async fn handover_execute(&self, project_id: &str, from_id: &str, to_id: &str, role: &str, summary: &str, after: &str, work: &str) -> Result<HandoverReport> {
        if !matches!(after, "keep" | "remove") { bail!("原员工之后的去向只能是 keep 或 remove"); }
        if !matches!(work, "keep" | "move" | "unassign") { bail!("名下还没开始的活只能是 keep（不动）、move（交给新人）或 unassign（改回未指定）"); }
        let (from, to) = self.db.check_handover(project_id, from_id, to_id, role)?;
        let mut rep = HandoverReport { from: from.name.clone(), to: to.name.clone(), role: role.into(), ..Default::default() };
        // 0. 原员工进行中的任务：先放弃（改动存成 WIP 提交，分支保留，计划条目回到待开始），放弃失败就不交接
        let project = self.db.get_project(project_id)?.context("项目不存在")?;
        let mut summary = summary.trim().to_string();
        if let Some(t) = self.db.active_task(from_id, &project.path)? {
            let desc = self.active_work_note(project_id, from_id).await?.unwrap_or_else(|| format!("《{}》，分支 {}", t.title, t.branch));
            let item_id: Option<String> = self.db.conn.lock().unwrap().query_row("SELECT id FROM plan_items WHERE task_id = ?1", [&t.id], |r| r.get(0)).ok();
            self.abandon_task(&t.id).await.context("放弃进行中的任务失败，没有交接")?;
            if let Some(id) = item_id {
                let _ = self.db.set_plan_note(&id, &format!("原由 {} 做到一半，改动保存在分支 {} 的 WIP 提交里，可以从那里接着做", from.name, t.branch));
            }
            summary.push_str(&format!("\n\n【交接时放弃的进行中任务】\n{desc}\n改动已保存为该分支上的 WIP 提交，分支保留；对应的计划条目已回到「待开始」。要接着做，可以从这个分支的 WIP 提交继续，也可以重新开始。"));
            rep.abandoned.push(desc);
        }
        let summary = summary.as_str();
        // 1. 新人接任（不在项目里就加入）
        if self.db.is_member(project_id, to_id)? { self.db.set_member_role(project_id, to_id, role)?; } else { self.db.add_member(project_id, to_id, role)?; }
        // 2. 原员工的去向，以及名下还没开始的活：交给新人（move）、改回未指定由自主推进按等级和能力重新分配（unassign）、不动（keep）
        match work {
            "move" => { let (p, a) = self.db.move_unstarted_work(project_id, from_id, to_id)?; rep.moved_plan_items = p; rep.moved_actions = a; }
            "unassign" => { let (p, a) = self.db.unassign_unstarted_work(project_id, from_id)?; rep.unassigned_plan_items = p; rep.unassigned_actions = a; }
            _ => {}
        }
        if after == "remove" {
            // 没处理的（keep）由 remove_member 改回未指定
            self.db.remove_member(project_id, from_id)?;
        } else if role != "lead" {
            // 负责人只能有一位，set_member_role 已经把原负责人降为开发；其他角色多人可以并存，原员工也降为开发
            self.db.set_member_role(project_id, from_id, "developer")?;
        }
        // 3. 负责人的附带职责：议题的负责人、进行中的会议的主持人
        if role == "lead" {
            let conn = self.db.conn.lock().unwrap();
            rep.moved_issues = conn.execute("UPDATE issues SET owner_id = ?3, updated_at = ?4 WHERE project_id = ?1 AND owner_id = ?2 AND status IN ('open','discussing','pending_decision')", params![project_id, from_id, to_id, now_ms()])?;
            rep.moved_meetings = conn.execute("UPDATE meetings SET host_id = ?3 WHERE project_id = ?1 AND host_id = ?2 AND status != 'closed'", params![project_id, from_id, to_id])?;
        }
        if role == "lead" {
            self.db.set_setting(&takeover_key(project_id), to_id)?;
        }
        // 4. 留给新人的一次性说明、项目记忆、事件
        let note = format!("[角色交接] {} 把这个项目的「{}」交接给了你。下面是交接说明，请先读完再开始工作：\n\n{}", from.name, role_label(role), summary.trim().chars().take(4500).collect::<String>());
        self.db.set_setting(&note_key(project_id, to_id), &note)?;
        let _ = self.db.add_memory(NewMemory {
            layer: "project".into(), project_id: Some(project_id.into()), kind: "decision".into(), title: format!("交接：{} → {}（{}）", from.name, to.name, role_label(role)),
            content: summary.trim().chars().take(3500).collect(), scope: "角色交接".into(), source_kind: "handover".into(), created_by: from.name.clone(), status: "verified".into(), ..Default::default()
        });
        let text = format!("{} 把「{}」交接给了 {}{}{}{}", from.name, role_label(role), to.name,
            if rep.moved_plan_items + rep.moved_actions > 0 { format!("；一并交过去 {} 个计划条目、{} 条行动项", rep.moved_plan_items, rep.moved_actions) } else { String::new() },
            if rep.unassigned_plan_items + rep.unassigned_actions > 0 { format!("；{} 个计划条目、{} 条行动项改回未指定", rep.unassigned_plan_items, rep.unassigned_actions) } else { String::new() },
            if rep.abandoned.is_empty() { String::new() } else { format!("；放弃了 {} 手上进行中的任务（WIP 已保留在分支上）", from.name) });
        self.db.append_event_for(Some(project_id), "role_handover", Some(to_id), None, &json!({"from": from.name, "to": to.name, "role": role, "after": after, "moved_plan_items": rep.moved_plan_items, "moved_actions": rep.moved_actions, "moved_issues": rep.moved_issues, "moved_meetings": rep.moved_meetings, "abandoned": rep.abandoned, "text": text}))?;
        Ok(rep)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::NewPlanItem;

    fn setup() -> (Db, String, Employee, Employee, Employee) {
        let db = Db::open_memory().unwrap();
        let p = db.create_project("P", "", "/tmp/p-handover").unwrap().id;
        let (old, new, dev) = (db.add_employee("old", "全栈", "x").unwrap(), db.add_employee("new", "全栈", "x").unwrap(), db.add_employee("dev", "全栈", "x").unwrap());
        db.add_member(&p, &old.id, "lead").unwrap();
        db.add_member(&p, &dev.id, "developer").unwrap();
        (db, p, old, new, dev)
    }

    #[test]
    fn checks_reject_bad_handovers() {
        let (db, p, old, new, dev) = setup();
        assert!(db.check_handover(&p, &old.id, &old.id, "lead").unwrap_err().to_string().contains("自己"));
        assert!(db.check_handover(&p, &dev.id, &new.id, "lead").unwrap_err().to_string().contains("不是「负责人」"), "只有当前担任这个角色的人才能交出去");
        assert!(db.check_handover(&p, &old.id, &new.id, "boss").is_err());
        db.set_employee_archived(&new.id, true).unwrap();
        assert!(db.check_handover(&p, &old.id, &new.id, "lead").unwrap_err().to_string().contains("归档"));
    }

    #[test]
    fn roles_can_only_be_handed_to_people_with_the_same_kind_of_job() {
        assert_eq!(role_group("架构师 / CTO"), "架构");
        assert_eq!(role_group("QA 测试工程师"), "测试");
        assert_eq!(role_group("项目负责人"), "负责人 / 管理");
        assert_eq!(role_group("全栈工程师"), "开发");
        assert_eq!(role_group("设计师"), "其他");
        let db = Db::open_memory().unwrap();
        let p = db.create_project("P", "", "/tmp/p-handover-same").unwrap().id;
        let dev1 = db.add_employee("dev1", "全栈工程师", "x").unwrap();
        let dev2 = db.add_employee("dev2", "后端开发工程师", "x").unwrap();
        let qa = db.add_employee("qa", "QA 测试工程师", "x").unwrap();
        let arch = db.add_employee("arch", "架构师 / CTO", "x").unwrap();
        db.add_member(&p, &dev1.id, "lead").unwrap();
        let ids: Vec<String> = db.handover_candidates(&dev1.id).unwrap().into_iter().map(|e| e.id).collect();
        assert_eq!(ids, vec![dev2.id.clone()], "候选人只有同类岗位的");
        let err = db.check_handover(&p, &dev1.id, &qa.id, "lead").unwrap_err().to_string();
        assert!(err.contains("不是同一类") && err.contains("QA 测试工程师"), "{err}");
        assert!(db.check_handover(&p, &dev1.id, &arch.id, "lead").is_err());
        assert!(db.check_handover(&p, &dev1.id, &dev2.id, "lead").is_ok());
    }

    #[test]
    fn moved_and_unassigned_items_are_recorded_in_the_schedule_history() {
        let (db, p, old, new, _dev) = setup();
        let a = db.create_plan_item(&p, &NewPlanItem { title: "A".into(), assignee_id: Some(old.id.clone()), ..Default::default() }, None).unwrap();
        let b = db.create_plan_item(&p, &NewPlanItem { title: "B".into(), assignee_id: Some(old.id.clone()), ..Default::default() }, None).unwrap();
        db.move_unstarted_work(&p, &old.id, &new.id).unwrap();
        let row = |id: &str| { let tl = db.timeline_view(&p).unwrap(); tl.scheduled.into_iter().chain(tl.unscheduled).find(|r| r.item.id == id).unwrap() };
        assert_eq!((row(&a).trigger.as_deref(), row(&a).reason.as_deref()), (Some("交接改派"), Some("old → new")));
        db.conn.lock().unwrap().execute("UPDATE plan_items SET assignee_id = ?2 WHERE id = ?1", [&b, &new.id]).unwrap();
        db.unassign_unstarted_work(&p, &new.id).unwrap();
        assert_eq!(row(&b).reason.as_deref(), Some("new → 未指定"));
    }

    #[test]
    fn snapshot_mentions_plan_and_the_outgoing_employees_unstarted_work() {
        let (db, p, old, _new, _dev) = setup();
        let id = db.create_plan_item(&p, &NewPlanItem { title: "写核心逻辑".into(), assignee_id: Some(old.id.clone()), ..Default::default() }, None).unwrap();
        db.set_plan_item_level(&id, 3).unwrap();
        let s = db.handover_snapshot(&p, &old.id, "lead").unwrap();
        assert!(s.contains("交出的角色：负责人") && s.contains("写核心逻辑") && s.contains("L3") && s.contains("old 名下还没开始的条目：1 个"), "{s}");
    }

    #[test]
    fn one_shot_note_is_taken_once() {
        let db = Db::open_memory().unwrap();
        assert!(db.take_handover_note("p", "e").is_none());
        db.set_setting(&note_key("p", "e"), "说明").unwrap();
        assert_eq!(db.take_handover_note("p", "e").as_deref(), Some("说明"));
        assert!(db.take_handover_note("p", "e").is_none(), "用完即清");
    }
}
