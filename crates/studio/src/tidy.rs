//! 整理需求：架构师只看不改地判断每个没结束的需求该撤掉、保留，还是要人定；人勾选后一次撤掉。
//! 架构师只给建议，撤不撤由人确认（见 docs/决策记录/整理需求由架构师建议.md）。
//!
//! 架构师回复里每个需求一行：“- 编号 撤掉|保留|要你定：理由”。认不出的行忽略；没给结论的需求不列。
//! 判断做不成（额度、超时等）时记下原因，人可以重来。

use crate::flow::{self, Observer, Summary};
use crate::role::Role;
use crate::session::{self, Approver, Mode, REVIEW, Request, git, prepare_worktree};
use anyhow::Result;
use crewforge_store::app::{AppData, Project};
use crewforge_store::repo::Repo;
use serde::Serialize;
use serde_json::json;

pub const WITHDRAW: &str = "撤掉";
pub const KEEP: &str = "保留";
pub const ASK: &str = "要你定";
const VERDICTS: [&str; 3] = [WITHDRAW, KEEP, ASK];

const DONE: &str = "tidy_suggested";
/// 人看了建议决定保留（建议撤掉或要你定的）：这次整理里不再问
const KEPT: &str = "tidy_kept";
const FAILED: &str = "tidy_failed";

/// 一个需求的建议。
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub status: String,
    /// 撤掉 | 保留 | 要你定
    pub verdict: String,
    pub reason: String,
}

/// 最近一次整理的建议。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Review {
    /// 只列现在还没结束的需求（撤掉以后就不再出现）
    pub items: Vec<Item>,
    /// 架构师的完整回复
    pub text: String,
    /// 判断没做成的原因；做成了是空
    pub error: String,
    /// 什么时候做的（Unix 毫秒）；还没做过是 0
    pub at: i64,
}

/// 让架构师判断，记下结果。判断本身失败时只记原因、返回 Ok；会话之外的错误照常返回。
pub async fn run<A: Approver>(app: &mut AppData, project: &Project, approver: &A, observer: &dyn Observer) -> Result<()> {
    let open: Vec<Summary> = flow::list(app.root(), project)?.into_iter().filter(|s| !flow::finished(&s.status)).collect();
    if open.is_empty() {
        app.append_event(DONE, Some(&project.id), json!({"items": [], "text": "没有没结束的需求。"}))?;
        observer.changed();
        return Ok(());
    }
    let (worktree, _) = prepare_worktree(app.root(), &project.path, REVIEW).await?;
    let base = git(&project.path, &["rev-parse", "HEAD"]).await?;
    reset(&worktree, &base).await?;
    let instruction = instruction(app, project, &open).await?;
    let request = Request { project, target: REVIEW, role: Role::Architect, instruction: &instruction, mode: Mode::ReadOnly, purpose: "tidy" };
    observer.changed();
    let outcome = session::run(app, &request, approver, &|event| observer.event(Role::Architect, event)).await;
    // 只读会话改了文件也不留：下次从主分支重来
    reset(&worktree, &base).await?;
    let failed = match &outcome {
        Err(e) => Some(format!("{e:#}")),
        Ok(out) if out.result.is_error => Some(format!("架构师的会话以错误结束：{}", out.result.error_reason())),
        Ok(out) if !out.forbidden.is_empty() => Some(format!("架构师改了文件（整理只看不改）：{}", out.forbidden.join("、"))),
        Ok(_) => None,
    };
    match (failed, outcome) {
        (Some(error), _) => app.append_event(FAILED, Some(&project.id), json!({"error": error}))?,
        (None, Ok(out)) => {
            let text = out.result.text.trim().to_string();
            app.append_event(DONE, Some(&project.id), json!({"items": parse(&text, &open), "text": text}))?
        }
        (None, Err(_)) => unreachable!("没出错就有结果"),
    }
    observer.changed();
    Ok(())
}

/// 最近一次的建议；已经结束（撤掉、完成、拆分）的需求不再列。
pub fn latest(app: &AppData, project: &Project) -> Result<Review> {
    let Some(event) = app.events()?.events.into_iter().rev().find(|e| (e.kind == DONE || e.kind == FAILED) && e.project_id.as_deref() == Some(project.id.as_str())) else {
        return Ok(Review::default());
    };
    if event.kind == FAILED {
        return Ok(Review { error: event.data["error"].as_str().unwrap_or_default().into(), at: event.at, ..Default::default() });
    }
    let open: Vec<Summary> = flow::list(app.root(), project)?.into_iter().filter(|s| !flow::finished(&s.status)).collect();
    let items: Vec<Item> = serde_json::from_value(event.data["items"].clone()).unwrap_or_default();
    let all = app.events()?.events;
    let kept: Vec<String> = all
        .iter()
        .filter(|e| e.kind == KEPT && e.at >= event.at && e.project_id.as_deref() == Some(project.id.as_str()))
        .filter_map(|e| e.data["requirement"].as_str().map(str::to_string))
        .collect();
    let items = items
        .into_iter()
        // 人决定保留的，改成保留、理由写明是人定的
        .map(|i| if kept.contains(&i.id) { Item { verdict: KEEP.into(), reason: format!("你决定保留（架构师原来的意见：{}）", i.reason), ..i } } else { i })
        .filter_map(|i| open.iter().find(|s| s.id == i.id).map(|s| Item { status: s.status.clone(), name: s.name.clone(), ..i }))
        .collect();
    Ok(Review { items, text: event.data["text"].as_str().unwrap_or_default().into(), error: String::new(), at: event.at })
}

/// 人看了建议决定保留这个需求：这次整理里不再问（下次整理架构师重新判断）。
pub fn keep(app: &mut AppData, project: &Project, id: &str) -> Result<()> {
    app.append_event(KEPT, Some(&project.id), json!({"requirement": id}))
}

/// 撤掉人勾选的需求，原因写架构师给的理由。只能撤架构师建议撤掉或要你定的：撤不撤由架构师建议、人拍板，没有手动撤掉。
/// 返回撤掉了的编号；中途出错时前面撤掉的照样算，错误里写明停在哪个。
pub async fn apply(app: &mut AppData, project: &Project, ids: &[String]) -> Result<Vec<String>> {
    let review = latest(app, project)?;
    for id in ids {
        if !review.items.iter().any(|i| &i.id == id && i.verdict != KEEP) {
            anyhow::bail!("架构师没有建议撤掉需求 {id}，不能撤（先在“整理需求”里让架构师判断）");
        }
    }
    let mut done = Vec::new();
    for id in ids {
        let reason = review.items.iter().find(|i| &i.id == id).map(|i| format!("整理需求：{}", i.reason)).unwrap_or_else(|| "整理需求".into());
        if let Err(e) = flow::withdraw(app, project, id, &reason).await {
            let before = if done.is_empty() { String::new() } else { format!("（已撤掉 {}）", done.join("、")) };
            anyhow::bail!("撤掉需求 {id} 时出错{before}：{e:#}");
        }
        done.push(id.clone());
    }
    Ok(done)
}

/// 只读工作区回到主分支：改过的还原，新建的删掉。
async fn reset(worktree: &std::path::Path, base: &str) -> Result<()> {
    git(worktree, &["reset", "-q", "--hard", base]).await?;
    git(worktree, &["clean", "-q", "-fd"]).await?;
    Ok(())
}

async fn instruction(app: &AppData, project: &Project, open: &[Summary]) -> Result<String> {
    let mut lines = Vec::new();
    for s in open {
        let dir = flow::current_dir(app.root(), project, &s.id);
        let r = Repo::open(&dir)?.requirement(&s.id)?;
        let branch = format!("req/{}", s.id);
        let ahead = git(&project.path, &["rev-list", "--count", &format!("HEAD..{branch}")]).await.unwrap_or_else(|_| "0".into());
        let tasks = if s.tasks_total > 0 { format!("，任务 {}/{} 完成", s.tasks_done, s.tasks_total) } else { String::new() };
        let depends = if r.depends.is_empty() { String::new() } else { format!("，依赖需求 {}", r.depends.join("、")) };
        let goal = r.goal.trim().lines().filter(|l| !l.trim().is_empty()).collect::<Vec<_>>().join(" ");
        lines.push(format!("## 需求 {} {}\n状态：{}{tasks}{depends}；分支 {branch} 比主分支多 {ahead} 个提交\n目标：{goal}", s.id, s.name, s.status));
    }
    Ok(format!(
        "你是架构师。提出人要整理这个项目里还没结束的需求，请你逐个判断该撤掉、保留，还是要提出人定。只看不改任何文件，也不要改需求的状态；撤不撤由提出人确认。\n\n\
         判断标准：\n\
         - {WITHDRAW}：目标不是要交付给用户的东西，而是对现状的观察、理由或计划（比如“某分支还没合并”“两边会冲突”“某处还没实现”），多半是把别人回复里的理由建成了需求；或者和另一个需求做的是同一件事、已经被它覆盖。\n\
         - {KEEP}：有要交付的业务目标，而且没有别的需求在做同一件事。\n\
         - {ASK}：要提出人做业务上的选择才能定（比如两个需求对同一功能的做法不同，留哪个），理由里写清要他选什么、你推荐哪个。\n\
         拿不准的不要写{WITHDRAW}，写{ASK}。需要时用 git log、git show 看各需求分支（req/编号）上做了什么，用 git show 分支:路径 读分支上的文件。\n\n\
         回复只写名单，每个需求一行，不漏不重：“- 编号 {WITHDRAW}|{KEEP}|{ASK}：一句理由”，例如“- 014 {WITHDRAW}：是需求 012 回复里的理由，不是要交付的东西”。名单写完空一行，可以再写几句总的说明。\n\n\
         没结束的需求：\n\n{}",
        lines.join("\n\n")
    ))
}

/// 认出“- 编号 结论：理由”的行；只要名单里有的编号，每个编号取第一次出现的。
fn parse(text: &str, open: &[Summary]) -> Vec<Item> {
    let mut items: Vec<Item> = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("- ") else { continue };
        let rest = rest.trim_start_matches("需求").trim_start().trim_start_matches(['*', ' ']);
        let id: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        let Some(summary) = open.iter().find(|s| s.id == id) else { continue };
        if items.iter().any(|i| i.id == id) {
            continue;
        }
        let after = rest[id.len()..].trim_start().trim_start_matches(['*', ' ']);
        let Some(verdict) = VERDICTS.iter().find(|v| after.starts_with(**v)) else { continue };
        let reason = after[verdict.len()..].trim_start_matches(['*', ' ']).trim_start_matches(['：', ':']).trim().to_string();
        items.push(Item { id, name: summary.name.clone(), status: summary.status.clone(), verdict: verdict.to_string(), reason });
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(id: &str) -> Summary {
        Summary { id: id.into(), name: format!("需求{id}"), level: "M".into(), status: "设计".into(), tasks_done: 0, tasks_total: 0 }
    }

    #[test]
    fn 认出每个需求的结论() {
        let text = "- 009 保留：随时能问路，任务已做完\n- **014** 撤掉：是 012 回复里的理由\n- 需求 011 要你定：和 009 的做法不同\n- 014 保留：重复的不算\n- 099 撤掉：名单里没有\n- 015 看不懂\n\n说明：\n- 016 撤掉：说明里的也认（编号在名单里）";
        let items = parse(text, &[s("009"), s("011"), s("014"), s("015"), s("016")]);
        let got: Vec<(&str, &str, &str)> = items.iter().map(|i| (i.id.as_str(), i.verdict.as_str(), i.reason.as_str())).collect();
        assert_eq!(got, [
            ("009", "保留", "随时能问路，任务已做完"),
            ("014", "撤掉", "是 012 回复里的理由"),
            ("011", "要你定", "和 009 的做法不同"),
            ("016", "撤掉", "说明里的也认（编号在名单里）"),
        ]);
    }
}
