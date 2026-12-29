//! 门禁建议：架构师只看不改地判断每个还没接入的质量门禁该“接入”“不适用”还是“保持待定”，人勾选后交给开发去改
//! （改 quality-gates.json 是改检查配置，对话模式会停下给人看）。见 docs/决策记录/门禁由架构师建议.md。
//!
//! 架构师回复里每个门禁一行：“- 名字 接入|不适用|保持待定：理由”。名字用 unit、arch、guard、e2e、ci（也认中文名）。
//! 建议按当时 quality-gates.json 里 gates 的内容记下；内容改了就算过期，界面提示重新判断。

use crate::flow::{INTEGRATION_RULE, Observer};
use crate::role::Role;
use crate::session::{self, Approver, Mode, REVIEW, Request, git, prepare_worktree};
use crate::standards::GATES;
use anyhow::Result;
use crewforge_store::app::{AppData, Project};
use serde::Serialize;
use serde_json::{Value, json};

pub const WIRE: &str = "接入";
pub const NOT_APPLICABLE: &str = "不适用";
pub const KEEP: &str = "保持待定";
/// 五类门禁和 quality-gates.json 的写法，和项目里的 check_gates.py 一致。
const GATE_RULES: &str = "- unit 单元测试：测试通过且实际执行数大于 0；第一段业务逻辑完成时接入。\n\
- arch 架构检查：依赖方向、分层、禁用调用；第一条可机检的约束确定时接入。\n\
- guard 规则守卫：新增跳过、删除测试、跳过登记到期；由 scripts/check 运行。\n\
- e2e 端到端测试：第一个完整用户流程交付前。\n\
- ci 持续集成：调用项目脚本，不吞掉失败；有远程仓库后、首次合并前。\n\
- 每项在 gates 里写 status：已接入 / 待定（due 写何时必须接入）/ 不适用（reason 写原因）。已接入要有 command、entry，测试类还要 count_pattern（唯一一个捕获组，取执行的测试数）和 injection（故意弄失败一次、确认会拦住的结果）。\n\
- 不能空跑通过，不能静默跳过：临时跳过登记在 skips，写原因、负责人、到期日，经人审批。";

const VERDICTS: [&str; 3] = [WIRE, NOT_APPLICABLE, KEEP];

const DONE: &str = "gates_suggested";
const FAILED: &str = "gates_failed";

/// 一个门禁的建议。
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
pub struct Item {
    /// unit、arch、guard、e2e、ci
    pub gate: String,
    /// 中文名
    pub label: String,
    /// 接入 | 不适用 | 保持待定
    pub verdict: String,
    pub reason: String,
}

/// 最近一次的门禁建议。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Review {
    pub items: Vec<Item>,
    pub text: String,
    /// 判断没做成的原因
    pub error: String,
    /// 什么时候做的；还没做过是 0
    pub at: i64,
    /// 之后 quality-gates.json 的门禁改过：建议可能过时
    pub stale: bool,
}

/// 主分支上 quality-gates.json 里的 gates（读不出是 Null）。
fn current_gates(project: &Project) -> Value {
    std::fs::read_to_string(project.path.join("quality-gates.json")).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).map(|v| v["gates"].clone()).unwrap_or(Value::Null)
}

/// 让架构师判断。判断本身失败时只记原因、返回 Ok。
pub async fn run<A: Approver>(app: &mut AppData, project: &Project, approver: &A, observer: &dyn Observer) -> Result<()> {
    let gates = current_gates(project);
    let pending: Vec<(&str, &str, String)> = GATES
        .iter()
        .map(|(name, label)| (*name, *label, gates[*name]["status"].as_str().unwrap_or("").to_string()))
        .filter(|(_, _, status)| status != "已接入")
        .collect();
    if pending.is_empty() {
        app.append_event(DONE, Some(&project.id), json!({"items": [], "text": "门禁都已接入。", "gates": gates}))?;
        observer.changed();
        return Ok(());
    }
    let (worktree, _) = prepare_worktree(app.root(), &project.path, REVIEW).await?;
    let base = git(&project.path, &["rev-parse", "HEAD"]).await?;
    reset(&worktree, &base).await?;
    let remote = !git(&project.path, &["remote"]).await.unwrap_or_default().trim().is_empty();
    let list: Vec<String> = pending.iter().map(|(name, label, status)| format!("- {name}（{label}）：现在是“{}”", if status.is_empty() { "没写" } else { status })).collect();
    let instruction = format!(
        "你是架构师。提出人想知道项目里还没接入的质量门禁要不要做。请逐个判断，只看不改任何文件（不要改 quality-gates.json），由提出人确认后交给开发去改。\n\n\
         先看 quality-gates.json、scripts/check、scripts/verify、总体设计（docs/技术设计/总体设计.md）。这个项目的门禁要求：\n{GATE_RULES}\n这个项目{remote}。\n\
         {INTEGRATION_RULE}\n\n\
         还没接入的门禁：\n{}\n\n\
         判断标准：\n\
         - {WIRE}：现在就该接入，或者其实已经在跑了、只是状态没改（比如 scripts/check 里已经调用了对应脚本）。理由里写清接入后的入口和命令。\n\
         - {NOT_APPLICABLE}：这个项目不需要（比如集成测试由 AI 测试员按用例实测，不写 e2e 脚本）。理由会写进配置，要具体。\n\
         - {KEEP}：现在还不到时候（比如没有远程仓库就接不了持续集成），理由写清等什么条件。\n\n\
         回复只写名单，每个门禁一行，不漏不重：“- 名字 {WIRE}|{NOT_APPLICABLE}|{KEEP}：一句理由”，名字用上面括号前的英文。名单写完空一行，可以再写几句说明。",
        list.join("\n"),
        remote = if remote { "有远程仓库" } else { "没有远程仓库" },
    );
    let request = Request { project, target: REVIEW, role: Role::Architect, instruction: &instruction, mode: Mode::ReadOnly, purpose: "gates_review" };
    observer.changed();
    let outcome = session::run(app, &request, approver, &|event| observer.event(Role::Architect, event)).await;
    reset(&worktree, &base).await?;
    let failed = match &outcome {
        Err(e) => Some(format!("{e:#}")),
        Ok(out) if out.result.is_error => Some(format!("架构师的会话以错误结束：{}", out.result.error_reason())),
        Ok(out) if !out.forbidden.is_empty() => Some(format!("架构师改了文件（判断只看不改）：{}", out.forbidden.join("、"))),
        Ok(_) => None,
    };
    match (failed, outcome) {
        (Some(error), _) => app.append_event(FAILED, Some(&project.id), json!({"error": error}))?,
        (None, Ok(out)) => {
            let text = out.result.text.trim().to_string();
            let names: Vec<&str> = pending.iter().map(|(n, _, _)| *n).collect();
            app.append_event(DONE, Some(&project.id), json!({"items": parse(&text, &names), "text": text, "gates": gates}))?
        }
        (None, Err(_)) => unreachable!("没出错就有结果"),
    }
    observer.changed();
    Ok(())
}

/// 最近一次的建议；已经接入的门禁不再列。
pub fn latest(app: &AppData, project: &Project) -> Result<Review> {
    let Some(event) = app.events()?.events.into_iter().rev().find(|e| (e.kind == DONE || e.kind == FAILED) && e.project_id.as_deref() == Some(project.id.as_str())) else {
        return Ok(Review::default());
    };
    if event.kind == FAILED {
        return Ok(Review { error: event.data["error"].as_str().unwrap_or_default().into(), at: event.at, ..Default::default() });
    }
    let gates = current_gates(project);
    let items: Vec<Item> = serde_json::from_value(event.data["items"].clone()).unwrap_or_default();
    let items = items.into_iter().filter(|i| gates[i.gate.as_str()]["status"].as_str() != Some("已接入")).collect();
    Ok(Review { items, text: event.data["text"].as_str().unwrap_or_default().into(), error: String::new(), at: event.at, stale: event.data["gates"] != gates })
}

/// 人勾选的建议写成一段交给开发的话（在对话模式里改 quality-gates.json，改检查配置会停下给人看）。
pub fn instruction_for(review: &Review, gates: &[String]) -> String {
    let lines: Vec<String> = review
        .items
        .iter()
        .filter(|i| gates.contains(&i.gate) && i.verdict != KEEP)
        .map(|i| match i.verdict.as_str() {
            WIRE => format!("- {}（{}）：接入。{}", i.label, i.gate, i.reason),
            _ => format!("- {}（{}）：标为不适用，原因写：{}", i.label, i.gate, i.reason),
        })
        .collect();
    format!(
        "按架构师的建议改质量门禁（quality-gates.json）。要求：\n{GATE_RULES}\n\n要改的：\n{}\n\n接入的要把命令接进对应的项目脚本，并确认脚本能跑通；标不适用的写清原因。只改门禁相关的配置和脚本。",
        lines.join("\n")
    )
}

pub(crate) async fn reset(worktree: &std::path::Path, base: &str) -> Result<()> {
    git(worktree, &["reset", "-q", "--hard", base]).await?;
    git(worktree, &["clean", "-q", "-fd"]).await?;
    Ok(())
}

/// 认出“- 名字 结论：理由”的行；名字是英文名或中文名，只认还没接入的，每个取第一次。
fn parse(text: &str, names: &[&str]) -> Vec<Item> {
    let mut items: Vec<Item> = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("- ") else { continue };
        let rest = rest.trim_start_matches(['*', '`', ' ']);
        let Some((name, label)) = GATES.iter().find(|(n, l)| names.contains(n) && (rest.starts_with(n) || rest.starts_with(l))).map(|(n, l)| (*n, *l)) else { continue };
        if items.iter().any(|i| i.gate == name) {
            continue;
        }
        let after = rest.strip_prefix(name).or_else(|| rest.strip_prefix(label)).unwrap_or(rest);
        let after = after.trim_start_matches(['*', '`', ' ', '（', '(']).trim_start_matches(label).trim_start_matches(['）', ')', ' ', '*', '`']);
        let Some(verdict) = VERDICTS.iter().find(|v| after.starts_with(**v)) else { continue };
        let reason = after[verdict.len()..].trim_start_matches(['*', ' ']).trim_start_matches(['：', ':']).trim().to_string();
        items.push(Item { gate: name.into(), label: label.into(), verdict: verdict.to_string(), reason });
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 认出每个门禁的建议() {
        let text = "- guard 接入：scripts/check 里已经调用 guard.py\n- **e2e**（端到端测试） 不适用：集成测试由 AI 测试员按用例实测\n- 持续集成 保持待定：没有远程仓库\n- unit 接入：已经接入的不认\n- arch 看不懂\n- guard 不适用：重复的不认";
        let items = parse(text, &["arch", "guard", "e2e", "ci"]);
        let got: Vec<(&str, &str, &str)> = items.iter().map(|i| (i.gate.as_str(), i.verdict.as_str(), i.reason.as_str())).collect();
        assert_eq!(got, [("guard", "接入", "scripts/check 里已经调用 guard.py"), ("e2e", "不适用", "集成测试由 AI 测试员按用例实测"), ("ci", "保持待定", "没有远程仓库")]);
    }
}
