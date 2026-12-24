//! 架构师评估：开发或测试提出的、要人决定的提案，先由架构师只看不改地评估，人看了评估再定走哪条路。仍由人定，架构师不裁决。
//! - 要改架构：测试写用例、开发做任务时提出“需要改架构”。结论：改架构 / 改设计 / 换做法（换做法只在实施阶段）。
//!   见 docs/决策记录/要改架构先由架构师评估.md。
//! - 测试有误：开发做任务时认为测试有误。结论：改测试 / 改用例 / 改实现 / 改设计。见 docs/决策记录/测试有误先由架构师评估.md。
//!
//! 架构师回复第一行写“结论：…”，之后写理由和方案。结论认不出来时照样记下全文，只是没有建议。
//! 评估做不成（额度、超时等）时记下原因，不影响已经停下的状态：人仍然可以直接选，也可以重做评估。

use crate::flow::{self, ARCH_PREFIX, CONFIRM_ARCH, Observer};
use crate::role::Role;
use crate::session::{self, Approver, Mode, Request, prepare_worktree};
use anyhow::{Context, Result, bail};
use crewforge_store::app::{AppData, Event, Project};
use crewforge_store::repo::{Repo, TaskState};
use serde::Serialize;
use serde_json::json;

pub const CHANGE_ARCH: &str = "改架构";
pub const CHANGE_DESIGN: &str = "改设计";
/// 只在实施阶段：按现有设计换一种实现方法（提出方误解了架构的也归这里）
pub const CHANGE_APPROACH: &str = "换做法";
/// 测试有误的几种结论；改设计和要改架构的共用 [`CHANGE_DESIGN`]
pub const FIX_TEST: &str = "改测试";
pub const FIX_CASES: &str = "改用例";
pub const FIX_CODE: &str = "改实现";
/// 任务做完过、测试没过的原因在运行环境：什么都不改，重跑测试
pub const RETEST: &str = "重跑测试";

/// 开发认为测试有误时任务阻塞原因的开头
pub const TEST_DISPUTE_PREFIX: &str = "开发认为测试有误：";
/// 提出测试有误的事件（评估挂在它后面）；提出要改架构的是 `arch_needed`
pub const TEST_DISPUTED: &str = "test_disputed";
/// 其他原因的阻塞也从 `task_blocked` 起算（要改架构、测试有误先记各自的事件，再记 `task_blocked`，起点照样在评估之前）
const RAISED: [&str; 3] = ["arch_needed", TEST_DISPUTED, "task_blocked"];

/// 提案是哪一种。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Arch,
    TestDispute,
    /// 任务因为其他原因阻塞（测试或用例在写完后被改过、开发反复改了不能改的文件等）
    Blocked,
}

const DONE: &str = "arch_assessed";
const FAILED: &str = "arch_assess_failed";

/// 最近一次“需要改架构”之后的评估。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Assessment {
    /// 改架构 | 改设计 | 换做法；认不出来是空
    pub verdict: String,
    /// 架构师的完整回复
    pub text: String,
    /// 评估没做成的原因；做成了是空
    pub error: String,
}

/// 谁在哪一步提出的。
pub(crate) struct Proposal<'a> {
    pub id: &'a str,
    /// 实施阶段是任务编号，写用例阶段是 None
    pub task: Option<(&'a str, &'a str)>,
    pub by: Role,
    pub reason: &'a str,
    pub kind: Kind,
}

/// 调用架构师评估，记下结果。评估本身失败时只记下原因、返回 Ok：状态已经停在等人决定，人可以直接选或重做评估。
/// 会话之外的错误（比如写不了事件）照常返回。
pub(crate) async fn run<A: Approver>(app: &mut AppData, project: &Project, proposal: &Proposal<'_>, approver: &A, observer: &dyn Observer) -> Result<()> {
    let id = proposal.id;
    let (worktree, _) = prepare_worktree(app.root(), &project.path, id).await?;
    let design = flow::design_path(&Repo::open(&worktree)?.requirement(id)?)?;
    // 任务做完过、只是测试没过：多一种结论，不改东西、重跑测试
    let retest = matches!(proposal.kind, Kind::TestDispute | Kind::Blocked) && crate::implement::retestable(&worktree, id).is_some();
    let mut instruction = instruction(proposal, &design);
    if retest {
        instruction.push_str(&format!(
            "\n\n还可以选这个结论，和上面的并列：\n- {RETEST}：没有东西要改，是运行环境的问题（端口被占、依赖的服务没开、机器太忙导致超时等），或者只差重跑确认。\n\
             这个任务的内容已经做完过。系统会直接重跑测试（同一项目的测试由系统排队，不会同时跑），不再经过开发和测试角色。只要不需要先改测试、用例、实现或设计就能重跑，就选它；\
             测试本身以后值得另外改进的，写在方案里，不影响选它。"
        ));
    }
    let target = proposal.task.map_or(id, |(task, _)| task);
    let request = Request { project, target, role: Role::Architect, instruction: &instruction, mode: Mode::ReadOnly, purpose: "arch_assess" };
    let task = proposal.task.map(|(task, _)| task);
    observer.changed();
    let outcome = session::run(app, &request, approver, &|event| observer.event(Role::Architect, event)).await;
    let failed = match &outcome {
        Err(e) => Some(format!("{e:#}")),
        Ok(out) if out.result.is_error => Some(format!("架构师的会话以错误结束：{}", out.result.error_reason())),
        Ok(out) if !out.forbidden.is_empty() => Some(format!("架构师改了文件（评估只看不改）：{}", out.forbidden.join("、"))),
        Ok(_) => None,
    };
    match (failed, outcome) {
        (Some(error), _) => app.append_event(FAILED, Some(&project.id), json!({"requirement": id, "task": task, "error": error}))?,
        (None, Ok(out)) => {
            let text = out.result.text.trim().to_string();
            app.append_event(DONE, Some(&project.id), json!({"requirement": id, "task": task, "verdict": verdict(&text, allowed(proposal, retest)), "text": text}))?
        }
        (None, Err(_)) => unreachable!("没出错就有结果"),
    }
    observer.changed();
    Ok(())
}

fn allowed(proposal: &Proposal<'_>, retest: bool) -> &'static [&'static str] {
    match (proposal.kind, proposal.task.is_some()) {
        (Kind::TestDispute | Kind::Blocked, _) if retest => &[FIX_TEST, FIX_CASES, FIX_CODE, CHANGE_DESIGN, RETEST],
        (Kind::TestDispute, _) | (Kind::Blocked, _) => &[FIX_TEST, FIX_CASES, FIX_CODE, CHANGE_DESIGN],
        (Kind::Arch, true) => &[CHANGE_ARCH, CHANGE_DESIGN, CHANGE_APPROACH],
        (Kind::Arch, false) => &[CHANGE_ARCH, CHANGE_DESIGN],
    }
}

fn instruction(proposal: &Proposal<'_>, design: &str) -> String {
    if proposal.kind == Kind::Blocked {
        let (task, title) = proposal.task.unwrap_or_default();
        return format!(
            "任务 {task} {title} 阻塞了，原因：\n{reason}\n\n\
             你是架构师。在提出人决定之前，先评估这个阻塞该怎么解开、交给谁：只看不改任何文件，不裁决，由提出人定。对照这个需求的设计 {design}、docs/用例/ 里相关的用例、测试和分支上的代码（git log、git diff 看最近改了什么）。\n\n\
             回复第一行写“结论：”加下面之一（只写一个）：\n\
             - {FIX_CODE}：交给开发接着做，按现有的测试和用例改实现（比如开发不该改测试，改回去后照测试实现）。\n\
             - {FIX_TEST}：测试本身要改，交给测试。\n\
             - {FIX_CASES}：用例（业务规则）要改，交给测试改用例和测试。\n\
             - {CHANGE_DESIGN}：设计本身有问题，要退回设计。\n\n\
             之后写两段：\n\
             理由：阻塞的原因是什么，为什么这样解开。\n\
             方案：交出去要怎么改，能直接照做（{FIX_CASES}的另起一行写“新规则：”，之后写每条要改的用例编号和改后的规则原文）。",
            reason = proposal.reason
        );
    }
    if proposal.kind == Kind::TestDispute {
        let (task, title) = proposal.task.unwrap_or_default();
        return format!(
            "开发做任务 {task} {title} 时认为测试有误：\n{reason}\n\n\
             你是架构师。在提出人决定之前，先评估谁对、该谁改：只看不改任何文件，不裁决，由提出人定。对照这个需求的设计 {design}、docs/用例/ 里相关的用例、测试和分支上的代码。\n\n\
             回复第一行写“结论：”加下面之一（只写一个）：\n\
             - {FIX_TEST}：用例没问题，测试写错了（比如测试之间共用状态、断言和用例不符）。\n\
             - {FIX_CASES}：用例之间冲突、照着写不出来，或者和设计不符。\n\
             - {FIX_CODE}：测试和用例都没错，实现该换个做法。\n\
             - {CHANGE_DESIGN}：设计本身有问题，不改设计就做不了。\n\n\
             之后写两段：\n\
             理由：开发说的成不成立，冲突在哪里（写出具体的用例编号和测试名）。\n\
             方案：{FIX_TEST}的，写测试要怎么改；{FIX_CASES}的，另起一行写“新规则：”，之后每条要改的用例写编号和改后的规则原文，再写测试相应怎么改；{FIX_CODE}的，写实现该怎么做；{CHANGE_DESIGN}的，写设计要改什么。",
            reason = proposal.reason
        );
    }
    let (who, when) = match proposal.task {
        Some((task, title)) => (proposal.by.name(), format!("做任务 {task} {title}")),
        None => (proposal.by.name(), "写用例和测试".to_string()),
    };
    let approach = if proposal.task.is_some() {
        format!("- {CHANGE_APPROACH}：不改架构，也不改设计，按已经批准的设计、用例和测试换一种实现方法就能做。提出方误解了现有架构的，也选这个，并写明误解在哪里。\n")
    } else {
        String::new()
    };
    let tasks = if proposal.task.is_some() { "要拆开、合并或补任务的，选“改设计”（会退回设计重新拆任务，已写的代码保留）。" } else { "" };
    format!(
        "{who}在{when}时认为需要改项目的总体设计：\n{reason}\n\n\
         你是架构师。在提出人决定之前，先评估这个提案：只看不改任何文件。对照总体设计 docs/技术设计/总体设计.md、这个需求的设计 {design}、分支上的用例、测试和代码。\n\n\
         回复第一行写“结论：”加下面之一（只写一个）：\n\
         - {CHANGE_ARCH}：现有总体设计确实撑不住，要改。\n\
         - {CHANGE_DESIGN}：不改架构，改这个需求的设计就能做。\n\
         {approach}{tasks}\n\n\
         之后写两段：\n\
         理由：提出的原因成不成立，现有架构哪里撑得住或撑不住。\n\
         方案：{CHANGE_ARCH}的，写总体设计改哪几处、影响哪些模块和其他需求；{CHANGE_DESIGN}的，写设计要改什么；{CHANGE_APPROACH}的，写现有架构下具体怎么做、用现有的什么代替、要注意什么。",
        reason = proposal.reason
    )
}

/// 第一行“结论：…”里的结论，只认 `allowed` 里的。
fn verdict(text: &str, allowed: &[&'static str]) -> &'static str {
    let Some(first) = text.lines().map(str::trim).find(|l| !l.is_empty()) else { return "" };
    let Some(rest) = first.strip_prefix("结论").map(|r| r.trim_start_matches(['：', ':', ' '])) else { return "" };
    allowed.iter().copied().find(|v| rest.starts_with(v)).unwrap_or("")
}

/// 最近一次提案（需要改架构或测试有误；实施阶段按任务）之后的最新评估；还没评估过是 None。
pub fn latest(app: &AppData, project: &Project, id: &str, task: Option<&str>) -> Result<Option<Assessment>> {
    let events = app.events()?.events;
    let mine = |e: &&Event| e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id && e.data["task"].as_str() == task;
    // 这个功能之前就阻塞的任务没有提出的记录：重做的评估都算它的（之前没有评估可言）
    let since = events.iter().filter(mine).rev().find(|e| RAISED.contains(&e.kind.as_str())).map_or(0, |e| e.at);
    Ok(events.iter().filter(mine).rev().take_while(|e| e.at >= since).find(|e| e.kind == DONE || e.kind == FAILED).map(|e| {
        let text = |key: &str| e.data[key].as_str().unwrap_or_default().to_string();
        Assessment { verdict: text("verdict"), text: text("text"), error: text("error") }
    }))
}

/// 重做评估：写用例阶段停在待确认架构（测试提的），或实施中有任务因要改架构、测试有误而阻塞。
pub async fn rerun<A: Approver>(app: &mut AppData, project: &Project, id: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let result = async {
        let (worktree, _) = prepare_worktree(app.root(), &project.path, id).await?;
        let repo = Repo::open(&worktree)?;
        let status = repo.requirement(id)?.status;
        if status == CONFIRM_ARCH {
            let asked = app.events()?.events.into_iter().rev().find(|e| e.kind == "arch_needed" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id && e.data["task"].is_null()).context("没有找到要改架构的提出记录")?;
            let by = asked.data["by"].as_str().unwrap_or(Role::Architect.name());
            if by != Role::Tester.name() {
                bail!("是架构师自己提出要改架构的，他的回复就是评估");
            }
            let reason = asked.data["reason"].as_str().unwrap_or_default().to_string();
            return run(app, project, &Proposal { id, task: None, by: Role::Tester, reason: &reason, kind: Kind::Arch }, approver, observer).await;
        }
        let (task, kind, reason) = repo
            .tasks(id)?
            .into_iter()
            .filter(|t| t.state == TaskState::Blocked)
            .find_map(|t| {
                let blocked = t.blocked.clone()?;
                let (kind, reason) = match (blocked.strip_prefix(ARCH_PREFIX), blocked.strip_prefix(TEST_DISPUTE_PREFIX)) {
                    (Some(r), _) => (Kind::Arch, r.trim().to_string()),
                    (_, Some(r)) => (Kind::TestDispute, r.trim().to_string()),
                    // 架构师不改架构后要改设计：结论已经有了（退回设计），不再评估
                    _ if blocked.starts_with(crate::implement::REDESIGN_PREFIX) => return None,
                    _ => (Kind::Blocked, blocked.trim().to_string()),
                };
                Some((t, kind, reason))
            })
            .context("没有要评估的提案：不在待确认架构，也没有阻塞的任务")?;
        run(app, project, &Proposal { id, task: Some((&task.id, &task.title)), by: Role::Developer, reason: &reason, kind }, approver, observer).await
    }
    .await;
    flow::record(app, project, id, result, observer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_verdict_comes_from_the_first_line_and_depends_on_the_stage() {
        let cases = |task| Proposal { id: "001", task, by: Role::Tester, reason: "", kind: Kind::Arch };
        let (writing, building) = (allowed(&cases(None), false), allowed(&cases(Some(("001-1", ""))), true));
        let disputed = Proposal { id: "001", task: Some(("001-1", "")), by: Role::Developer, reason: "", kind: Kind::TestDispute };
        let dispute = allowed(&disputed, false);
        assert_eq!(verdict("结论：重跑测试", dispute), "", "任务没做完过不能只重跑");
        assert_eq!(verdict("结论：重跑测试", allowed(&disputed, true)), RETEST);
        assert_eq!(verdict("结论：改架构\n理由：…", writing), CHANGE_ARCH);
        assert_eq!(verdict("\n 结论: 改设计。\n", writing), CHANGE_DESIGN);
        assert_eq!(verdict("结论：换做法\n方案：…", building), CHANGE_APPROACH);
        assert_eq!(verdict("结论：换做法", writing), "", "写用例阶段没有换做法");
        assert_eq!(verdict("我觉得要改架构", building), "", "第一行不是结论就认不出");
        assert_eq!(verdict("", building), "");
        assert_eq!(verdict("结论：改用例。新规则：…", dispute), FIX_CASES);
        assert_eq!(verdict("结论：改实现", dispute), FIX_CODE);
        assert_eq!(verdict("结论：改设计", dispute), CHANGE_DESIGN);
        assert_eq!(verdict("结论：换做法", dispute), "", "测试有误没有换做法");
    }
}
