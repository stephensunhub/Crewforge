//! 集成测试（AI 驱动，唯一的集成测试方式）：人点了才跑，把选中的用例按业务功能分批，交给测试角色逐条测，判断失败的提 bug。
//! 见 docs/design-integration-test.md、docs/决策记录/集成测试按端来测.md。
//!
//! - 测哪些、分几批、产品起没起来由 [`crate::integration`] 先定好，不调用模型。
//! - 一批一个新会话，测完马上记 `ai_case_results`（同一次的 `run` 相同）、提 bug，再开始下一批；停下不丢已经测完的。
//! - 在专用工作区（分支 `aitest`）里测：每批先重置到主分支，测完把改动撤掉，不碰人的主目录。
//! - 测试角色用自动模式（`Mode::Test`，和 Claude Code 的 auto 一样不问人）：不开沙箱，危险操作直接拦下；要测网页的批次才带浏览器工具。
//! - 回复里每条用例一行“C-编号：通过 / 失败 / 判断不了：看到的现象”；产品中途坏了写一行“环境不可用：原因”，后面的批次不再开始。

use crate::flow::Observer;
use crate::integration::{self, Ask, Batch, Plan, manifest::Manifest};
use crate::role::Role;
use crate::session::{self, AI_TEST, Approver, Mode, Request, git, prepare_worktree};
use anyhow::{Result, bail};
use crewforge_store::app::{AppData, Event, Project};
use crewforge_store::repo::Verify;
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;

pub const EVENT: &str = "ai_case_results";
/// 开始测哪一批
const BATCH: &str = "ai_batch";
const DOWN: &str = "环境不可用";
/// 人看过认可的；形状和 `ai_case_results` 一样，按时间和 AI 的结果排在一起
pub(crate) const ACCEPTED: &str = "ai_case_accepted";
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
    /// 是人看过认可的，不是 AI 测的
    pub human: bool,
}

/// 人看过了，算通过：AI 有的项在本地测不了，重测多少次都是“判断不了”。之后 AI 再测，以新的结果为准。
pub fn accept(app: &mut AppData, project: &Project, case: &str) -> Result<()> {
    let repo = crewforge_store::repo::Repo::open(&project.path)?;
    if !repo.cases()?.iter().any(|c| c.id == case && c.kind == crewforge_store::repo::CaseKind::Integration) {
        bail!("主分支上没有集成用例 {case}");
    }
    let now = latest(&events_of(app, project)?, case);
    if now.result == PASSED {
        bail!("{case} 已经是通过");
    }
    if let Some(bug) = repo.bugs()?.iter().find(|b| b.status != "已关闭" && crate::bugs::mentions_case(&b.case, case)) {
        bail!("{case} 还有没关闭的 {}：是误报就先在 bug 页关掉它", bug.id);
    }
    let note = if now.result.is_empty() { "你看过，认可通过".to_string() } else { format!("你看过，认可通过。之前是{}：{}", now.result, now.note) };
    app.append_event(ACCEPTED, Some(&project.id), json!({"results": {case: {"result": PASSED, "note": note}}}))
}

pub(crate) fn events_of(app: &AppData, project: &Project) -> Result<Vec<Event>> {
    Ok(app.events()?.events.into_iter().filter(|e| (e.kind == EVENT || e.kind == ACCEPTED) && e.project_id.as_deref() == Some(project.id.as_str())).collect())
}

/// 正在测第几批：“第 2 / 8 批：退款（用户端网页），12 条”；这一批已经有结果了是空。
pub(crate) fn batch_label(events: &[Event], project_id: &str) -> String {
    let last = events.iter().rev().find(|e| (e.kind == BATCH || e.kind == EVENT) && e.project_id.as_deref() == Some(project_id));
    last.filter(|e| e.kind == BATCH).and_then(|e| e.data["label"].as_str()).unwrap_or_default().to_string()
}

/// 测完、停下或没测成都记进事件；后两种把原因交给调用方。
pub async fn run<A: Approver>(app: &mut AppData, project: &Project, ask: &Ask, approver: &A, observer: &dyn Observer) -> Result<()> {
    let id = uuid::Uuid::new_v4().to_string();
    let mut planned = 0;
    let outcome = test(app, project, ask, &id, &mut planned, approver, observer).await;
    if let Err(e) = &outcome {
        app.append_event(EVENT, Some(&project.id), json!({"scope": ask.scope.to_json(), "run": id, "planned": planned, "error": format!("{e:#}")}))?;
    }
    observer.changed();
    outcome
}

async fn test<A: Approver>(app: &mut AppData, project: &Project, ask: &Ask, id: &str, planned: &mut usize, approver: &A, observer: &dyn Observer) -> Result<()> {
    let (worktree, _) = prepare_worktree(app.root(), &project.path, AI_TEST).await?;
    let base = git(&project.path, &["branch", "--show-current"]).await?;
    // 每次从主分支的最新代码开始；这个工作区只给 AI 测试用，上次留下的都不要
    reset(&worktree, &base).await?;
    let Plan { manifest, batches, blocked } = integration::plan(app, project, &worktree, ask).await?;
    let left_out: Vec<String> = blocked.iter().map(|b| format!("{} 条没测：{}", b.count, b.reason)).collect();
    if batches.is_empty() {
        bail!("{}", left_out.join("\n"));
    }
    *planned = batches.iter().map(|b| b.cases.len()).sum();
    // 临时目录只留这一次的东西（截图、日志、临时脚本），上次留下的清掉，免得越积越大
    let scratch = session::ai_test_scratch(app.root(), &project.id);
    if scratch.exists() {
        std::fs::remove_dir_all(&scratch)?;
    }
    std::fs::create_dir_all(&scratch)?;
    let of = batches.len();
    for (n, batch) in batches.iter().enumerate() {
        // 第一批刚查过；后面的批次隔了很久，产品可能已经停了
        if n > 0 {
            for env in manifest.environments.iter().filter(|e| batch.surfaces.iter().any(|s| manifest.surface(s).is_some_and(|s| s.environment == e.name))) {
                let why = integration::not_ready(&worktree, env).await?;
                if !why.is_empty() {
                    bail!("{DOWN}：“{}”{}", env.name, why.join("；"));
                }
            }
        }
        let label = format!("第 {} / {of} 批：{}（{}），{} 条", n + 1, batch.feature, batch.surfaces.join("、"), batch.cases.len());
        app.append_event(BATCH, Some(&project.id), json!({"run": id, "label": label}))?;
        observer.changed();
        let done = one(app, project, &manifest, batch, &worktree, &base, &scratch, approver, observer).await?;
        let results: BTreeMap<_, _> = done.verdicts.into_iter().map(|(id, (result, note))| (id, json!({"result": result, "note": note}))).collect();
        app.append_event(EVENT, Some(&project.id), json!({
            "scope": ask.scope.to_json(), "run": id, "planned": *planned, "results": results, "cost_usd": done.cost, "bugs": done.bugs, "left_out": left_out,
        }))?;
        observer.changed();
        if let Some(why) = done.down {
            bail!("{DOWN}：{why}");
        }
    }
    Ok(())
}

struct Done {
    verdicts: BTreeMap<String, (String, String)>,
    cost: Option<f64>,
    bugs: Vec<String>,
    /// 产品中途坏了的原因
    down: Option<String>,
}

/// 测一批。
#[allow(clippy::too_many_arguments)]
async fn one<A: Approver>(app: &mut AppData, project: &Project, manifest: &Manifest, batch: &Batch, worktree: &Path, base: &str, scratch: &Path, approver: &A, observer: &dyn Observer) -> Result<Done> {
    let instruction = instruction(manifest, batch, scratch);
    let browser = batch.surfaces.iter().any(|s| manifest.surface(s).is_some_and(|s| s.kind == "web"));
    let request = Request { project, target: AI_TEST, role: Role::Tester, instruction: &instruction, mode: Mode::Test { browser }, purpose: "ai_test" };
    let out = session::run(app, &request, approver, &|event| observer.event(Role::Tester, event)).await;
    // 测试中对工作区的任何改动都撤掉（AI 测试不改项目）
    reset(worktree, base).await?;
    let out = out?;
    if out.result.is_error {
        bail!("测试角色的会话以错误结束：{}", out.result.error_reason());
    }
    let ids: Vec<String> = batch.cases.iter().map(|c| c.id.clone()).collect();
    let mut verdicts = parse(&out.result.text, &ids);
    let mut down = down(&out.result.text);
    if down.is_none() && verdicts.len() > 1 && verdicts.values().all(|(r, _)| r == UNSURE) {
        // 一条都判断不了，说明不了哪条用例有问题，多半是产品或工具不对：不往下测了
        down = Some(format!("这一批一条都判断不了：{}", verdicts.values().next().map(|v| v.1.as_str()).unwrap_or_default()));
    }
    if down.is_some() {
        // 产品坏了之后的“判断不了”说明不了用例什么
        verdicts.retain(|_, (result, _)| result != UNSURE);
    } else if verdicts.is_empty() {
        bail!("AI 的回复里没有按“C-编号：通过 / 失败 / 判断不了：现象”写出任何一条结果。它的回复：{}", out.result.text);
    }
    // 和用例不一致的提 bug，通过的关掉这条用例没关闭的 bug
    let findings: Vec<crate::bugs::Finding> = verdicts
        .iter()
        .filter_map(|(id, (result, note))| {
            let case = batch.cases.iter().find(|c| &c.id == id)?;
            Some(crate::bugs::Finding { case: &case.id, title: &case.title, result, note })
        })
        .collect();
    let bugs = crate::bugs::record_findings(project, &findings, &scratch.to_string_lossy()).await?;
    Ok(Done { verdicts, cost: out.result.cost_usd, bugs, down })
}

async fn reset(worktree: &Path, base: &str) -> Result<()> {
    git(worktree, &["reset", "-q", "--hard", base]).await?;
    git(worktree, &["clean", "-q", "-fd"]).await?;
    Ok(())
}

const WEB: &str = "网页：像用户一样在 Chrome 里操作。用 claude-in-chrome 开头的工具打开页面、点击、输入、看结果，以你亲眼看到的为准；不要用无头浏览器或项目的 e2e 脚本代替，也不要用直接发请求代替操作。\
先用 tabs_create_mcp 新建自己的标签页，只在自己建的标签页里操作，测完关掉；不要动人已经开着的标签页。等页面加载完、数字不再变了再读。不要从页面里取令牌。";
const API: &str = "后端接口：它的用户就是调用它的程序，所以用真实的请求来测。向正在运行的服务发请求（curl 等），核对返回的状态和内容；用例要看账目、记录的，再查数据库或消息，只查不改。\
要验证被拒绝的情况，就照用例发不合规则的请求。每条都写清楚发了什么、返回了什么。不要用单元测试、直接调用内部代码代替。";

fn instruction(manifest: &Manifest, batch: &Batch, scratch: &Path) -> String {
    let surfaces: Vec<_> = batch.surfaces.iter().filter_map(|s| manifest.surface(s)).collect();
    let has = |kind: &str| surfaces.iter().any(|s| s.kind == kind);
    let how: String = [(has("web"), WEB), (has("api"), API)].iter().filter(|(on, _)| *on).map(|(_, text)| format!("- {text}\n")).collect();
    let places: String = surfaces
        .iter()
        .map(|s| format!("- {}：{}{}\n", s.name, s.url, if s.guide.is_empty() { String::new() } else { format!("，说明见 {}", s.guide) }))
        .collect();
    let accounts: String = manifest
        .accounts
        .iter()
        .filter(|a| surfaces.iter().any(|s| s.accounts.contains(&a.name)))
        .map(|a| {
            let how = match a.how.as_str() {
                "register" => "你自己在本地产品里注册测试账户，密码现生成，不写进回复",
                "login" => "提出人已经在 Chrome 里登录好，直接用；发现没登录就把要用它的用例写“判断不了：某某没登录”，不要找密码、不要自己登录；备注和这里说的不一样时，以这里为准",
                _ => "还不能给你，要用它的用例写“判断不了”",
            };
            format!("- {}：{how}{}\n", a.name, if a.note.is_empty() { String::new() } else { format!("（{}）", a.note) })
        })
        .collect();
    let section = |title: &str, body: &str| if body.is_empty() { String::new() } else { format!("{title}\n{body}\n") };
    let rules: String = manifest.rules.iter().map(|r| format!("- {r}\n")).collect();
    let list: String = batch
        .cases
        .iter()
        .map(|c| {
            // 这一批只有一个端时不用每条都写
            let on = if surfaces.len() > 1 { format!("在哪测：{}\n", manifest.places(&batch.feature, &c.id, &c.surfaces).join("、")) } else { String::new() };
            format!("## {} {}\n{on}验证：{}\n\n{}\n", c.id, c.title, if c.verify == Verify::Manual { "人工（操作后看了再判断，比如画面、观感）" } else { "自动" }, c.body.trim())
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "你是测试，这次由你亲自测试下面这些用例（业务功能：{feature}），逐条判断产品现在是否符合。系统按你的结果给判断失败的用例提 bug，所以失败要写清楚看到了什么、和用例哪里不一致；你不改任何文件和状态。\n\n\
         产品已经在运行，系统刚检查过，不要自己部署或重装它。用例的前置或步骤写明要改配置、停启某个服务的，照做，测完这一条马上恢复，并确认产品又正常了；没写明的不要动。\n\n\
         {places}{how}{accounts}{rules}\
         规矩：\n\
         - 只访问上面写的本地地址，只用测试账号；别的网站一律不打开、不登录。\n\
         - 一条一条测：满足前置、照步骤操作、逐项核对预期、做完清理，再测下一条。\n\
         - 不要改项目里的任何文件（改了也会被撤掉）；临时脚本、截图写到 {scratch}。你已经在项目的工作区里，不用先 cd。\n\
         - 拿不准的操作会被拦下，被拒绝了就换个办法或写“判断不了”。不要推送代码、不要改工作区以外的东西。\n\n\
         回复里每条用例单独一行，格式固定：`C-编号：通过：实际看到的内容；没核对：无`、`C-编号：失败：不符合：预期……，实际看到……；没核对：……`、`C-编号：判断不了：原因；没核对：……`。\
         预期常有好几项，要逐项核对，全部核对过、都符合才能写通过。“没核对”后面写预期里你没有实际看过的每一项（包括做不了的、忘了做的、只看了一部分的），一项都没有才写“无”；用例写明由别的用例核对的不算。\
         有没核对的就回去补，补不了就写“判断不了”，不要写通过。\
         只有亲眼看到和预期不一样才写失败，并写出哪一条预期、实际是什么；没测完、测不了、看到的都符合只是有没核对的，都不是失败，写“判断不了”。失败会直接提 bug 给开发。都写在这一行里，不要另起一行补充。\
         写看到的实际数字和文字，不要只写“正常”“符合预期”；没有真的操作过就不能写通过。\n\
         测的时候发现产品打不开了、服务停了、浏览器工具连不上：已经测完的照写，剩下的不用逐条写，另起一行写 `{DOWN}：原因`，然后结束。只是某一条测不了时不要这样写。\n\n\
         要测的用例：\n\n{list}",
        feature = batch.feature,
        places = section("在哪测：", &places),
        how = section("怎么测：", &how),
        accounts = section("账号：", &accounts),
        rules = section("项目自己的规矩：", &rules),
        scratch = scratch.display()
    )
}

/// 回复里的“环境不可用：原因”。
fn down(text: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let rest = l.trim().trim_start_matches(['-', '*', ' ', '`']).strip_prefix(DOWN)?;
        let why = rest.strip_prefix(['：', ':'])?.trim().trim_end_matches('`').trim();
        Some(if why.is_empty() { "AI 没写原因".into() } else { why.to_string() })
    })
}

/// 写没写出哪里不符合。
fn mismatch(note: &str) -> bool {
    ["不符合：", "不符合:"].iter().filter_map(|m| note.split_once(m)).any(|(_, what)| {
        let what = what.trim_matches(|c: char| c.is_whitespace() || "；;。．.，,｜|`".contains(c));
        !what.is_empty() && !["无", "没有"].contains(&what)
    })
}

/// 把行尾的“没核对：……”分出来；写“无”或没写是空。
fn unchecked(note: &str) -> (String, String) {
    const MARK: &str = "没核对";
    let at = [format!("{MARK}："), format!("{MARK}:")].iter().filter_map(|m| note.rfind(m.as_str()).map(|i| (i, i + m.len()))).max();
    let Some((start, end)) = at else { return (note.to_string(), String::new()) };
    let ends = |c: char| c.is_whitespace() || "；;。．.，,｜|`".contains(c);
    let left = note[end..].trim_matches(ends);
    let left = if ["无", "没有", "暂无"].contains(&left) { "" } else { left };
    (note[..start].trim_end_matches(ends).to_string(), left.to_string())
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
        let (note, unchecked) = unchecked(&note);
        let against = mismatch(&note);
        // 说不出看到了什么、或预期还有没核对的“通过”不能算
        let one = if result == PASSED && !unchecked.is_empty() {
            (UNSURE.to_string(), format!("AI 写了通过，但预期没有全部核对。没核对：{unchecked}。已看到：{note}"))
        } else if result == PASSED && note.is_empty() {
            (UNSURE.to_string(), "AI 写了通过，但没写看到了什么".to_string())
        } else if result == FAILED && !against {
            // 没测完也写成失败的，不能当 bug 提出去
            (UNSURE.to_string(), format!("AI 写了失败，但没写出哪里和预期不符，没有提 bug。它写的：{note}{}", if unchecked.is_empty() { String::new() } else { format!("。没核对：{unchecked}") }))
        } else if unchecked.is_empty() {
            (result.to_string(), note)
        } else {
            (result.to_string(), format!("{note}。没核对：{unchecked}"))
        };
        out.insert(id.clone(), one);
    }
    out
}

/// 一次测了几条、一条都判断不了：当时产品多半没起来，不算测过（以前会逐条记下来）。返回写的原因。
pub(crate) fn told_nothing(e: &Event) -> Option<&str> {
    let results = e.data["results"].as_object().filter(|r| r.len() > 1)?;
    results.values().all(|v| v["result"] == UNSURE).then(|| results.values().next().and_then(|v| v["note"].as_str()).unwrap_or_default())
}

/// 每条用例最近一次 AI 测试的判断（跑一条、跑一个需求的只含部分用例，所以按用例找）。
pub fn latest(events: &[Event], case: &str) -> Verdict {
    events
        .iter()
        .rev()
        .filter(|e| told_nothing(e).is_none())
        .find_map(|e| {
            let r = &e.data["results"][case];
            Some(Verdict { result: r["result"].as_str()?.to_string(), note: r["note"].as_str().unwrap_or_default().to_string(), at: e.at, human: e.kind == ACCEPTED })
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_case_line_is_read_and_others_are_ignored() {
        let ids = vec!["C-小镇迷宫-009".to_string(), "C-小镇迷宫-022".to_string(), "C-小镇迷宫-030".to_string()];
        let text = "测完了。\n- C-小镇迷宫-009：通过：点现成问法后出现回答\n`C-小镇迷宫-022：失败：不符合：预期回到起点，实际通关画面还在`\nC-小镇迷宫-030: 判断不了: 浏览器打不开\nC-别的-001：通过：不在这次要测的里\n总结：一条失败。";
        let r = parse(text, &ids);
        assert_eq!(r["C-小镇迷宫-009"], ("通过".to_string(), "点现成问法后出现回答".to_string()));
        assert_eq!(r["C-小镇迷宫-022"].0, "失败");
        assert_eq!(r["C-小镇迷宫-030"], ("判断不了".to_string(), "浏览器打不开".to_string()));
        assert_eq!(r.len(), 3, "不在这次要测的不算");
        assert_eq!(parse("C-小镇迷宫-009：通过", &ids)["C-小镇迷宫-009"].0, "判断不了", "没写看到了什么不算通过");
        let one = |line: &str| parse(line, &ids)["C-小镇迷宫-009"].clone();
        assert_eq!(one("C-小镇迷宫-009：通过：看到 3 分；没核对：无。"), ("通过".to_string(), "看到 3 分".to_string()));
        let (result, note) = one("C-小镇迷宫-009：通过：返回 200；没核对：英文界面、登录失效");
        assert!(result == "判断不了" && note.contains("没核对：英文界面、登录失效") && note.contains("已看到：返回 200"), "{note}");
        assert_eq!(one("C-小镇迷宫-009：失败：不符合：预期 3 分，实际 2 分；没核对: 英文界面"), ("失败".to_string(), "不符合：预期 3 分，实际 2 分。没核对：英文界面".to_string()));
        for hedged in ["C-小镇迷宫-009：失败：看到的都符合，只是没测完；没核对：老用户", "C-小镇迷宫-009：失败：不符合：无；没核对：老用户"] {
            let (result, note) = one(hedged);
            assert!(result == "判断不了" && note.contains("没有提 bug") && note.contains("没核对：老用户"), "{note}");
        }
        assert_eq!(one("C-小镇迷宫-009：判断不了：后台没登录；没核对：无").1, "后台没登录");
        assert_eq!(down("C-小镇迷宫-009：通过：好\n- `环境不可用：8088 连不上`").as_deref(), Some("8088 连不上"));
        assert_eq!(down("C-小镇迷宫-009：判断不了：环境不可用"), None);
    }
}
