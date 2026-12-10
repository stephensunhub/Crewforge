//! 集成测试（AI 驱动，唯一的集成测试方式）：人点了才跑，把选中的用例交给测试角色逐条测，判断失败的提 bug。
//! 见 docs/决策记录/集成测试只由AI驱动.md、让AI测试改用auto模式.md。
//!
//! - 在专用工作区（分支 `aitest`）里测：每次先重置到主分支，测完把改动撤掉，不碰人的主目录。
//! - 测试角色用自动模式（`Mode::Test`，和 Claude Code 的 auto 一样不问人）：不开沙箱、带浏览器操作工具，危险操作直接拦下。
//! - 集成用例：像用户一样操作真实的产品；单元用例：跑单元测试命令并读结果；人工验证的用例：看了再判断。
//! - 回复里每条用例一行“C-编号：通过 / 失败 / 判断不了：看到的现象”，解析后记 `ai_case_results`；
//!   失败的提 bug（已有没关闭的就补记录），通过的把这条用例没关闭的 bug 关掉（`bugs::record_findings`）。

use crate::cases::Scope;
use crate::flow::Observer;
use crate::role::Role;
use crate::session::{self, AI_TEST, Approver, Mode, Request, git, prepare_worktree};
use anyhow::{Result, bail};
use crewforge_store::app::{AppData, Project};
use crewforge_store::repo::{Case, CaseKind, Repo, Verify};
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;

pub const EVENT: &str = "ai_case_results";
pub const PASSED: &str = "通过";
pub const FAILED: &str = "失败";
pub const UNSURE: &str = "判断不了";

/// AI 对一条用例的判断。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Verdict {
    /// 通过 | 失败 | 判断不了；没测过是空
    pub result: String,
    /// AI 看到的现象
    pub note: String,
    /// 那次的时间（Unix 毫秒），没测过是 0
    pub at: i64,
}

pub async fn run<A: Approver>(app: &mut AppData, project: &Project, scope: &Scope, approver: &A, observer: &dyn Observer) -> Result<()> {
    let outcome = test(app, project, scope, approver, observer).await;
    let data = match &outcome {
        Ok((results, cost, bugs)) => json!({"scope": scope.to_json(), "results": results, "cost_usd": cost, "bugs": bugs}),
        Err(e) => json!({"scope": scope.to_json(), "error": format!("{e:#}")}),
    };
    app.append_event(EVENT, Some(&project.id), data)?;
    observer.changed();
    outcome.map(|_| ())
}

/// 返回（每条的结论，花了多少，提或改了的 bug）。
async fn test<A: Approver>(app: &mut AppData, project: &Project, scope: &Scope, approver: &A, observer: &dyn Observer) -> Result<(BTreeMap<String, serde_json::Value>, Option<f64>, Vec<String>)> {
    let (worktree, _) = prepare_worktree(app.root(), &project.path, AI_TEST).await?;
    let base = git(&project.path, &["branch", "--show-current"]).await?;
    // 每次从主分支的最新代码开始；这个工作区只给 AI 测试用，上次留下的都不要
    reset(&worktree, &base).await?;
    let cases: Vec<Case> = Repo::open(&worktree)?
        .cases()?
        .into_iter()
        .filter(|c| scope.includes(c))
        .collect();
    if cases.is_empty() {
        bail!("主分支上没有要测的用例");
    }
    // 临时目录只留这一次的东西（截图、日志、临时脚本），上次留下的清掉，免得越积越大
    let scratch = session::ai_test_scratch(app.root(), &project.id);
    if scratch.exists() {
        std::fs::remove_dir_all(&scratch)?;
    }
    std::fs::create_dir_all(&scratch)?;
    let unit_command = crate::implement::unit_command(&worktree)?;
    let instruction = instruction(&cases, unit_command.as_deref(), &scratch);
    let request = Request { project, target: AI_TEST, role: Role::Tester, instruction: &instruction, mode: Mode::Test, purpose: "ai_test" };
    let out = session::run(app, &request, approver, &|event| observer.event(Role::Tester, event)).await;
    // 测试中对工作区的任何改动都撤掉（AI 测试不改项目）
    reset(&worktree, &base).await?;
    let out = out?;
    if out.result.is_error {
        bail!("测试角色的会话以错误结束：{}", out.result.error_reason());
    }
    let ids: Vec<String> = cases.iter().map(|c| c.id.clone()).collect();
    let verdicts = parse(&out.result.text, &ids);
    if verdicts.is_empty() {
        bail!("AI 的回复里没有按“C-编号：通过 / 失败 / 判断不了：现象”写出任何一条结果。它的回复：{}", out.result.text);
    }
    // 和用例不一致的提 bug，通过的关掉这条用例没关闭的 bug
    let findings: Vec<crate::bugs::Finding> = verdicts
        .iter()
        .filter_map(|(id, (result, note))| {
            let case = cases.iter().find(|c| &c.id == id)?;
            Some(crate::bugs::Finding { case: &case.id, title: &case.title, result, note })
        })
        .collect();
    let bugs = crate::bugs::record_findings(project, &findings, &scratch.to_string_lossy()).await?;
    let results = verdicts.into_iter().map(|(id, (result, note))| (id, json!({"result": result, "note": note}))).collect();
    Ok((results, out.result.cost_usd, bugs))
}

async fn reset(worktree: &std::path::Path, base: &str) -> Result<()> {
    git(worktree, &["reset", "-q", "--hard", base]).await?;
    git(worktree, &["clean", "-q", "-fd"]).await?;
    Ok(())
}

fn instruction(cases: &[Case], unit_command: Option<&str>, scratch: &std::path::Path) -> String {
    let list: String = cases
        .iter()
        .map(|c| {
            let kind = if c.kind == CaseKind::Integration { "集成" } else { "单元" };
            let verify = if c.verify == Verify::Manual { "人工" } else { "自动" };
            format!("## {} {}\n类型：{kind}　验证：{verify}\n\n{}\n", c.id, c.title, c.body.trim())
        })
        .collect::<Vec<_>>()
        .join("\n");
    let unit = unit_command.map_or("项目还没有接入单元测试命令，单元用例看代码判断，写明没法运行".to_string(), |c| format!("单元测试命令是 `{c}`"));
    format!(
        "你是测试，这次由你亲自测试下面这些用例，逐条判断产品现在是否符合。系统按你的结果给判断失败的用例提 bug，所以失败要写清楚看到了什么、和用例哪里不一致；你不改任何文件和状态。\n\n\
         怎么测：\n\
         - 类型是“集成”的：像用户一样操作真实的产品。怎么操作看总体设计（docs/技术设计/总体设计.md）技术栈表里“集成测试”一行；怎么启动看技术地图的命令一节。网页产品用 Chrome 浏览器工具（claude-in-chrome 开头的工具）亲自打开页面、点击、输入、看结果，以你亲眼操作看到的为准，不要用无头浏览器或项目的 e2e 脚本代替。\
         用 Chrome 时：先用 tabs_create_mcp 新建自己的标签页，只在自己建的标签页里操作，只打开产品的本地地址；不要动人已经开着的标签页，不要登录或改任何网站的账号；测完关掉自己开的标签页。拿不到 Chrome 工具（Chrome 没开或插件没连上）时，网页用例写“判断不了”并说明。\n\
         - 类型是“单元”的：{unit}，跑它、读输出，判断这条用例对应的测试过没过，没对应测试的看代码判断。\n\
         - 验证是“人工”的：同样操作产品，看了再判断（比如画面、观感）。\n\n\
         规矩：不要改项目里的任何文件（改了也会被撤掉）；临时脚本、截图写到 {scratch}。需要启动开发服务时测完要停掉。你已经在项目的工作区里，不用先 cd；拿不准的操作会被拦下或问人，被拒绝了就换个办法或写“判断不了”。不要推送代码、不要改工作区以外的东西。\n\n\
         回复里每条用例单独一行，格式固定：`C-编号：通过：看到的现象`、`C-编号：失败：看到的现象和哪里不符合`、`C-编号：判断不了：原因`。每条都要写，最后可以另写总结。\n\n\
         要测的用例：\n\n{list}",
        scratch = scratch.display()
    )
}

/// 回复里“C-编号：结论：现象”的各行；只认要测的用例，同一条写了多次取最后一次。
fn parse(text: &str, ids: &[String]) -> BTreeMap<String, (String, String)> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim().trim_start_matches(['-', '*', ' ']).trim_matches('`').trim();
        let Some(id) = ids.iter().find(|id| line.starts_with(id.as_str())) else { continue };
        let rest = line[id.len()..].trim_start_matches(['：', ':', ' ']);
        let Some(result) = [PASSED, FAILED, UNSURE].into_iter().find(|r| rest.starts_with(r)) else { continue };
        let note = rest[result.len()..].trim_start_matches(['：', ':', '，', ',', ' ']).trim().to_string();
        out.insert(id.clone(), (result.to_string(), note));
    }
    out
}

/// 每条用例最近一次 AI 测试的判断（跑一条、跑一个需求的只含部分用例，所以按用例找）。
pub fn latest(events: &[crewforge_store::app::Event], case: &str) -> Verdict {
    events
        .iter()
        .rev()
        .find_map(|e| {
            let r = &e.data["results"][case];
            Some(Verdict { result: r["result"].as_str()?.to_string(), note: r["note"].as_str().unwrap_or_default().to_string(), at: e.at })
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_case_line_is_read_and_others_are_ignored() {
        let ids = vec!["C-小镇迷宫-009".to_string(), "C-小镇迷宫-022".to_string(), "C-小镇迷宫-030".to_string()];
        let text = "测完了。\n- C-小镇迷宫-009：通过：点现成问法后出现回答\n`C-小镇迷宫-022：失败：点重新开始后通关画面还在`\nC-小镇迷宫-030: 判断不了: 浏览器打不开\nC-别的-001：通过：不在这次要测的里\n总结：一条失败。";
        let r = parse(text, &ids);
        assert_eq!(r["C-小镇迷宫-009"], ("通过".to_string(), "点现成问法后出现回答".to_string()));
        assert_eq!(r["C-小镇迷宫-022"].0, "失败");
        assert_eq!(r["C-小镇迷宫-030"], ("判断不了".to_string(), "浏览器打不开".to_string()));
        assert_eq!(r.len(), 3, "不在这次要测的不算");
    }
}
