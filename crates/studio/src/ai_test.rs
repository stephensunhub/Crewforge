//! 集成测试（AI 驱动，唯一的集成测试方式）：人点了才跑，把选中的用例按业务功能分批，交给测试角色逐条测，判断失败的提 bug。
//! 见 docs/design-integration-test.md、docs/决策记录/集成测试按端来测.md。
//!
//! - 测哪些、分几批、产品起没起来由 [`crate::integration`] 先定好，不调用模型。
//! - 一批一个新会话，测完马上记 `ai_case_results`（同一次的 `run` 相同）、提 bug，再开始下一批；停下不丢已经测完的。
//! - 在专用工作区（分支 `aitest`）里测：每批先重置到主分支，测完把改动撤掉，不碰人的主目录。
//! - 测试角色不问人（`Mode::Test`）：Claude 用 auto 模式，危险操作直接拦下；Codex 在它的系统沙箱里。要测网页的批次才带浏览器，要测手机端的才带虚拟 iPhone工具。
//! - AI 只逐项报告“预期、实际看到、符不符合”，按固定格式交（CLI 的 `--json-schema`、`--output-schema`）；通过、失败、判断不了由 [`conclude`] 算。
//!   不让 AI 自己下结论，也不从文字里猜它的意思：见 docs/决策记录/集成测试的结论由系统算.md。
//! - 产品没换过，上次通过、这次不符合的，先记“判断不了”等核实，再测还不符合才提 bug（[`passed_on`]）。
//! - 产品中途坏了，报告里写 `unavailable`，后面的批次不再开始。

use crate::flow::Observer;
use crate::integration::{self, Ask, Batch, Plan, manifest::Manifest};
use crate::role::Role;
use crate::session::{self, AI_TEST, Approver, Mode, Request, git, prepare_worktree};
use anyhow::{Result, bail};
use crewforge_store::app::{AppData, Event, Project};
use crewforge_store::repo::Verify;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;

pub const EVENT: &str = "ai_case_results";
/// 开始测哪一批
const BATCH: &str = "ai_batch";
/// 手机应用的版本记在这个名下，和各环境的放一起
const PHONE: &str = "手机应用";
const DOWN: &str = "环境不可用";
/// 人看过认可的；形状和 `ai_case_results` 一样，按时间和 AI 的结果排在一起
pub(crate) const ACCEPTED: &str = "ai_case_accepted";
pub const PASSED: &str = "通过";
pub const FAILED: &str = "失败";
pub const UNSURE: &str = "判断不了";

/// AI 对一条用例的判断。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Seen {
    #[serde(rename = "符合")]
    Match,
    #[serde(rename = "不符合")]
    Mismatch,
    #[serde(rename = "没看到")]
    NotSeen,
}

/// 预期里的一项。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub expect: String,
    /// 实际看到的；没看到的写原因
    pub saw: String,
    pub result: Seen,
}

#[derive(Debug, Deserialize)]
struct CaseReport {
    id: String,
    checks: Vec<Check>,
}

/// AI 测完一批交的报告。
#[derive(Debug, Deserialize)]
struct Report {
    cases: Vec<CaseReport>,
    /// 产品中途坏了的原因；没坏是空
    #[serde(default)]
    unavailable: String,
}

/// 报告的格式，交给 CLI 检查。Codex 要求每个对象都写 `additionalProperties: false`、每个字段都写类型。
pub(crate) fn schema() -> String {
    let text = |what: &str| json!({"type": "string", "description": what});
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["cases", "unavailable"],
        "properties": {
            "cases": {"type": "array", "items": {
                "type": "object",
                "additionalProperties": false,
                "required": ["id", "checks"],
                "properties": {
                    "id": text("用例编号，如 C-下单-001"),
                    "checks": {"type": "array", "minItems": 1, "description": "把这条用例的预期拆开，一项一条", "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["expect", "saw", "result"],
                        "properties": {
                            "expect": text("预期里的这一项"),
                            "saw": text("实际看到的数字和文字；没看到的写原因"),
                            "result": {"type": "string", "enum": ["符合", "不符合", "没看到"]}
                        }
                    }}
                }
            }},
            "unavailable": text("产品打不开、服务停了、浏览器工具连不上，没法继续时写原因；正常测完写空字符串")
        }
    })
    .to_string()
}

/// 一条用例的结论和说明。有一项不符合就是失败；否则有一项没看到就是判断不了；全部符合才是通过。
/// 没写看到了什么的，当作没看到。
fn conclude(checks: &[Check]) -> (&'static str, String) {
    let of = |r: Seen| checks.iter().filter(move |c| if c.saw.trim().is_empty() { r == Seen::NotSeen } else { c.result == r });
    let join = |list: Vec<String>| list.join("；");
    let missing = join(of(Seen::NotSeen).map(|c| if c.saw.trim().is_empty() { format!("{}（没写看到了什么）", c.expect) } else { format!("{}（{}）", c.expect, c.saw) }).collect());
    let missing = if missing.is_empty() { missing } else { format!("没看到：{missing}") };
    let wrong = join(of(Seen::Mismatch).map(|c| format!("预期{}，实际{}", c.expect, c.saw)).collect());
    if !wrong.is_empty() {
        let rest = if missing.is_empty() { String::new() } else { format!("。{missing}") };
        return (FAILED, format!("{wrong}{rest}"));
    }
    if checks.is_empty() {
        return (UNSURE, "没有报告任何一项预期".into());
    }
    if !missing.is_empty() {
        return (UNSURE, missing);
    }
    (PASSED, join(of(Seen::Match).map(|c| c.saw.clone()).collect()))
}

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
    /// 逐项核对的；以前的记录和人认可的没有
    pub checks: Vec<Check>,
}

/// 人看过了，算通过：AI 有的项在本地测不了，重测多少次都是“判断不了”。之后 AI 再测，以新的结果为准。
pub fn accept(app: &mut AppData, project: &Project, env: &str, case: &str) -> Result<()> {
    let repo = crewforge_store::repo::Repo::open(&project.path)?;
    if !repo.cases()?.iter().any(|c| c.id == case && c.kind == crewforge_store::repo::CaseKind::Integration) {
        bail!("主分支上没有集成用例 {case}");
    }
    let now = latest(&on(events_of(app, project)?, env), case);
    if now.result == PASSED {
        bail!("{case} 已经是通过");
    }
    if let Some(bug) = repo.bugs()?.iter().find(|b| b.status != "已关闭" && b.env == env && crate::bugs::mentions_case(&b.case, case)) {
        bail!("{case} 还有没关闭的 {}：是误报就先在 bug 页关掉它", bug.id);
    }
    let note = if now.result.is_empty() { "你看过，认可通过".to_string() } else { format!("你看过，认可通过。之前是{}：{}", now.result, now.note) };
    app.append_event(ACCEPTED, Some(&project.id), json!({"env": env, "results": {case: {"result": PASSED, "note": note}}}))
}

pub(crate) fn events_of(app: &AppData, project: &Project) -> Result<Vec<Event>> {
    Ok(app.events()?.events.into_iter().filter(|e| (e.kind == EVENT || e.kind == ACCEPTED) && e.project_id.as_deref() == Some(project.id.as_str())).collect())
}

/// 只要这个环境的记录：各环境的结果互不相干。
pub(crate) fn on(events: Vec<Event>, env: &str) -> Vec<Event> {
    events.into_iter().filter(|e| integration::env_of(e) == env).collect()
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
    // 之后打开的浏览器回到本机的地址
    integration::testing_on(app.root(), project, "")?;
    if let Err(e) = &outcome {
        app.append_event(EVENT, Some(&project.id), json!({"env": ask.env, "scope": ask.scope.to_json(), "run": id, "planned": planned, "error": format!("{e:#}")}))?;
    }
    observer.changed();
    outcome
}

async fn test<A: Approver>(app: &mut AppData, project: &Project, ask: &Ask, id: &str, planned: &mut usize, approver: &A, observer: &dyn Observer) -> Result<()> {
    let (worktree, _) = prepare_worktree(app.root(), &project.path, AI_TEST).await?;
    let base = git(&project.path, &["branch", "--show-current"]).await?;
    // 每次从主分支的最新代码开始；这个工作区只给 AI 测试用，上次留下的都不要
    reset(&worktree, &base).await?;
    let Plan { manifest, guides, batches, blocked } = integration::plan(app, project, &worktree, ask).await?;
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
    integration::testing_on(app.root(), project, &ask.env)?;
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
        let mut versions = BTreeMap::new();
        for env in manifest.environments.iter().filter(|e| batch.surfaces.iter().any(|s| manifest.surface(s).is_some_and(|s| s.environment == e.name))) {
            versions.insert(env.name.clone(), integration::version(&worktree, env).await?);
        }
        if batch.surfaces.iter().any(|s| manifest.surface(s).is_some_and(|s| s.kind == "mobile"))
            && let Some(mobile) = crewforge_engine::debug::Mobile::load(&worktree)?
        {
            // 手机应用现编，环境里的版本命令看不到它：用它那个目录的代码当版本
            let dir = mobile.dir.trim_matches('/').trim_start_matches("./").to_string();
            versions.insert(PHONE.into(), git(&worktree, &["rev-parse", &format!("HEAD:{}", if dir == "." { "" } else { &dir })]).await?.trim().to_string());
        }
        let done = one(app, project, &ask.env, &manifest, &guides, &versions, batch, &worktree, &base, &scratch, approver, observer).await?;
        let results: BTreeMap<_, _> = done.verdicts.into_iter().map(|(id, v)| (id, json!({"result": v.result, "note": v.note, "checks": v.checks, "conflict": v.conflict}))).collect();
        app.append_event(EVENT, Some(&project.id), json!({
            "env": ask.env, "scope": ask.scope.to_json(), "run": id, "planned": *planned, "results": results, "versions": versions, "cost_usd": done.cost, "bugs": done.bugs, "left_out": left_out,
        }))?;
        observer.changed();
        if let Some(why) = done.down {
            bail!("{DOWN}：{why}");
        }
    }
    Ok(())
}

struct Judged {
    result: &'static str,
    note: String,
    checks: Vec<Check>,
    /// 同一版产品上次通过、这次不符合
    conflict: bool,
}

struct Done {
    verdicts: BTreeMap<String, Judged>,
    cost: Option<f64>,
    bugs: Vec<String>,
    /// 产品中途坏了的原因
    down: Option<String>,
}

/// 测一批。
#[allow(clippy::too_many_arguments)]
async fn one<A: Approver>(app: &mut AppData, project: &Project, env: &str, manifest: &Manifest, guides: &str, versions: &BTreeMap<String, String>, batch: &Batch, worktree: &Path, base: &str, scratch: &Path, approver: &A, observer: &dyn Observer) -> Result<Done> {
    let instruction = instruction(env, manifest, guides, batch, scratch);
    let has = |kind: &str| batch.surfaces.iter().any(|s| manifest.surface(s).is_some_and(|s| s.kind == kind));
    let (browser, phone) = (has("web"), has("mobile"));
    let request = Request { project, target: AI_TEST, role: Role::Tester, instruction: &instruction, mode: Mode::Test { browser, phone }, purpose: "ai_test" };
    let out = session::run(app, &request, approver, &|event| observer.event(Role::Tester, event)).await;
    // 测试中对工作区的任何改动都撤掉（AI 测试不改项目）
    reset(worktree, base).await?;
    let out = out?;
    if out.result.is_error {
        bail!("测试角色的会话以错误结束：{}", out.result.error_reason());
    }
    let report: Report = match &out.result.structured {
        Some(v) => serde_json::from_value(v.clone()).map_err(|e| anyhow::anyhow!("AI 交的报告读不出来：{e}"))?,
        None => bail!("AI 没有按格式交报告。它的回复：{}", out.result.text),
    };
    let mut verdicts: BTreeMap<String, Judged> = BTreeMap::new();
    for c in report.cases.into_iter().filter(|c| batch.cases.iter().any(|x| x.id == c.id)) {
        let (result, note) = conclude(&c.checks);
        verdicts.insert(c.id, Judged { result, note, checks: c.checks, conflict: false });
    }
    let mut down = Some(report.unavailable.trim().to_string()).filter(|w| !w.is_empty());
    if down.is_none() && verdicts.is_empty() {
        bail!("AI 的报告里没有这一批的任何一条用例");
    }
    if down.is_none() && verdicts.len() > 1 && verdicts.values().all(|v| v.result == UNSURE) {
        // 一条都判断不了，说明不了哪条用例有问题，多半是产品或工具不对：不往下测了
        down = Some(format!("这一批一条都判断不了：{}", verdicts.values().next().map(|v| v.note.as_str()).unwrap_or_default()));
    }
    if down.is_some() {
        // 产品坏了之后的“判断不了”说明不了用例什么
        verdicts.retain(|_, v| v.result != UNSURE);
    }
    // 产品没换过，上次通过、这次不符合：两次里有一次看错了，先不当成产品的问题
    let before = on(events_of(app, project)?, env);
    for (id, v) in verdicts.iter_mut().filter(|(_, v)| v.result == FAILED) {
        let Some(case) = batch.cases.iter().find(|c| &c.id == id) else { continue };
        let envs: Vec<&str> = manifest.places(&batch.feature, id, &case.surfaces).iter().filter_map(|s| manifest.surface(s)).flat_map(|s| [Some(s.environment.as_str()), (s.kind == "mobile").then_some(PHONE)]).flatten().collect();
        if passed_on(&before, id, &envs, versions) {
            v.result = UNSURE;
            v.conflict = true;
            v.note = format!("前后不一致，要核实：正在运行的还是同一版，上次测是通过，这次{}。再测一次还是不符合就提 bug", v.note);
        }
    }
    // 和用例不一致的提 bug，通过的关掉这条用例没关闭的 bug
    let findings: Vec<crate::bugs::Finding> = verdicts
        .iter()
        .filter_map(|(id, v)| {
            let case = batch.cases.iter().find(|c| &c.id == id)?;
            Some(crate::bugs::Finding { case: &case.id, title: &case.title, result: v.result, note: &v.note })
        })
        .collect();
    let bugs = crate::bugs::record_findings(project, env, &findings, &scratch.to_string_lossy()).await?;
    Ok(Done { verdicts, cost: out.result.cost_usd, bugs, down })
}

async fn reset(worktree: &Path, base: &str) -> Result<()> {
    git(worktree, &["reset", "-q", "--hard", base]).await?;
    git(worktree, &["clean", "-q", "-fd"]).await?;
    Ok(())
}

const WEB: &str = "网页：像用户一样在浏览器里操作。用 browser_ 开头的工具打开页面、点击、输入、看结果，以你亲眼看到的为准；不要用别的浏览器或项目的 e2e 脚本代替，也不要用直接发请求代替操作。\
文字和数字用 browser_read 读，不从截图认；看布局、颜色、图表才截图。等页面加载完、数字不再变了再读。不要从页面里取令牌。\
这个浏览器和提出人、别的 AI 共用，登录也共用：普通标签页里的登录只拿来用，不要退出或换账号。你自己注册的账户都用无痕标签页，测完全部自动关掉。";
const MOBILE: &str = "手机应用：像用户一样在虚拟 iPhone 上操作，用 app_ 开头的工具，以你亲眼看到的为准。开测先用 app_run 编译并打开一次，装的是主分支现在的代码；编译不过或打不开就按“没法继续”报告，不要改代码。\
文字和数字用 app_read 读；看布局、颜色、图表，或读不到的，才截图。这台手机只给集成测试用，应用里的数据会留到下次：开始前先看是不是还登录着别的账户，要新账户就先退出。需要提出人登录的账号，手机里没登录就写“没看到”。";
const API: &str = "后端接口：它的用户就是调用它的程序，所以用真实的请求来测。向正在运行的服务发请求（curl 等），核对返回的状态和内容；用例要看账目、记录的，再查数据库或消息，只查不改。\
要验证被拒绝的情况，就照用例发不合规则的请求。每条都写清楚发了什么、返回了什么。不要用单元测试、直接调用内部代码代替。";

fn instruction(env: &str, manifest: &Manifest, guides: &str, batch: &Batch, scratch: &Path) -> String {
    let surfaces: Vec<_> = batch.surfaces.iter().filter_map(|s| manifest.surface(s)).collect();
    let has = |kind: &str| surfaces.iter().any(|s| s.kind == kind);
    let remote = if manifest.remote { format!("- 这次测的是远程环境“{env}”，不是本机：只在页面上操作；不停启服务、不改服务配置、不查库、不登录服务器、不跑部署命令。要做这些才能核对的项写“没看到”并说明。测试说明里讲本机怎么操作服务的内容，在这里不适用。提出人点了开测，就是决定测这个环境现在部署的版本：版本查不到、比仓库旧、没有部署记录，都不是停下或报“环境不可用”的理由，项目文档或清单规矩里这样写的也不算；只有页面打不开、用不了才算。不符合的项在看到的内容里写明是在这个环境上看到的。\n") } else { String::new() };
    let how: String = [(has("web"), WEB), (has("mobile"), MOBILE), (has("api"), API)].iter().filter(|(on, _)| *on).map(|(_, text)| format!("- {text}\n")).collect();
    let places: String = surfaces
        .iter()
        .map(|s| format!("- {}：{}{}\n", s.name, if s.kind == "mobile" { "虚拟 iPhone 上的手机应用" } else { &s.url }, if s.guide.is_empty() { String::new() } else { format!("，说明见 {}", s.guide) }))
        .collect();
    let accounts: String = manifest
        .accounts
        .iter()
        .filter(|a| surfaces.iter().any(|s| s.accounts.contains(&a.name)))
        .map(|a| {
            let how = match a.how.as_str() {
                "register" => "你自己在产品里注册测试账户，密码现生成，不写进回复。测网页时在无痕标签页里注册和操作（browser_tabs 新开时写 private），一个账户一个名字；这一批里几条用例能用同一个账户的就接着用，不用重新注册",
                "login" => "提出人已经在这个浏览器里登录好，用普通标签页打开就是登录好的，无痕的看不到；发现没登录，要用它的那几项写“没看到”，原因写没登录，接着测不用它的；不要找密码、不要自己登录；备注和这里说的不一样时，以这里为准",
                _ => "还不能给你，要用它的那几项写“没看到”",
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
        "你是测试，这次由你亲自测试下面这些用例（业务功能：{feature}），逐项核对产品现在是不是符合预期。你只报告实际看到了什么，结论由系统算；你不改任何文件和状态。\n\n\
         产品已经在运行，系统刚检查过，不要自己部署或重装它。用例的前置或步骤写明要改配置、停启某个服务的，照做，测完这一条马上恢复，并确认产品又正常了；没写明的不要动。\n\n\
         {places}{how}{remote}{accounts}{guides}{rules}\
         规矩：\n\
         - 只访问上面写的地址，只用测试账号；别的网站一律不打开、不登录。\n\
         - 一条一条测：满足前置、照步骤操作、逐项核对预期、做完清理，再测下一条。\n\
         - 不要改项目里的任何文件（改了也会被撤掉）；临时脚本、截图写到 {scratch}。你已经在项目的工作区里，不用先 cd。\n\
         - 拿不准的操作会被拦下，被拒绝了就换个办法，换不了的那几项写“没看到”。不要推送代码、不要改工作区以外的东西。\n\n\
         测完按规定的格式交报告。每条用例都要有，把它的“预期”拆成一项一项，每项写预期是什么、实际看到什么，再从三个里选一个：\n\
         - 符合：亲眼看到了，和预期一样。因为环境不同换了价格、账户这类测试数据，但预期照样成立的，仍是符合，在看到的内容里写明换了什么。\n\
         - 不符合：亲眼看到了，和预期不一样。先重做一次，再次出现才写。系统会直接给开发提 bug。\n\
         - 没看到：没有亲眼看到，不管是没做、做不了、前置做不出来、没登录、没截到，还是从别处推断的。原因写清楚。交报告前先回去补一次。\n\
         预期里“可能会……”“如果……就……”这类有条件的，条件没出现就不用列；用例写明由别的用例核对的也不用列。\
         看到的内容写实际的数字和文字，不要只写“正常”“符合预期”。\n\
         项目规矩里说“记没测”“记阻塞”“停下来请提出人”的，都写成“没看到”和原因，然后接着测别的。\
         产品打不开了、服务停了、浏览器或手机工具连不上，没法继续时：在 unavailable 里写原因，已经测完的照常报告，剩下的不用写。\n\n\
         要测的用例：\n\n{list}",
        feature = batch.feature,
        places = section("在哪测：", &places),
        how = section("怎么测：", &how),
        accounts = section("账号：", &accounts),
        guides = section("项目自己的测试说明（原文，动手前先看完，照着做。里面的工具名和你手上的不一样时，用作用相同的；和这里别的要求冲突时，比如谁来登录、结果怎么分、要不要写报告和改文件，以这里别的要求为准）：", guides.trim_end()),
        rules = section("项目自己的规矩（只看和这一批有关的）：", &rules),
        scratch = scratch.display()
    )
}

/// 这条用例上一次测是通过，而且它用到的环境当时和现在是同一版。不知道版本的不算。
fn passed_on(events: &[Event], case: &str, envs: &[&str], versions: &BTreeMap<String, String>) -> bool {
    let last = events.iter().rev().filter(|e| told_nothing(e).is_none()).find(|e| e.data["results"][case]["result"].is_string());
    last.is_some_and(|e| {
        e.data["results"][case]["result"] == PASSED && !envs.is_empty() && envs.iter().all(|n| versions.get(*n).is_some_and(|v| !v.is_empty() && e.data["versions"][*n] == v.as_str()))
    })
}

/// 一次测了几条、一条都判断不了：当时产品多半没起来，不算测过（以前会逐条记下来）。返回写的原因。
pub(crate) fn told_nothing(e: &Event) -> Option<&str> {
    let results = e.data["results"].as_object().filter(|r| r.len() > 1)?;
    results.values().all(|v| v["result"] == UNSURE && v["conflict"] != true).then(|| results.values().next().and_then(|v| v["note"].as_str()).unwrap_or_default())
}

/// 每条用例最近一次 AI 测试的判断（跑一条、跑一个需求的只含部分用例，所以按用例找）。
pub fn latest(events: &[Event], case: &str) -> Verdict {
    events
        .iter()
        .rev()
        .filter(|e| told_nothing(e).is_none())
        .find_map(|e| {
            let r = &e.data["results"][case];
            Some(Verdict { result: r["result"].as_str()?.to_string(), note: r["note"].as_str().unwrap_or_default().to_string(), at: e.at, human: e.kind == ACCEPTED, checks: serde_json::from_value(r["checks"].clone()).unwrap_or_default() })
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(expect: &str, saw: &str, result: Seen) -> Check {
        Check { expect: expect.into(), saw: saw.into(), result }
    }

    #[test]
    fn the_conclusion_follows_from_the_checks() {
        use Seen::*;
        let (ok, bad, no) = (check("余额减少", "减少 2417.5265", Match), check("手续费 0", "手续费 0.0001", Mismatch), check("英文提示", "没有英文界面", NotSeen));
        let of = |c: &[&Check]| conclude(&c.iter().map(|c| (*c).clone()).collect::<Vec<_>>());
        assert_eq!(of(&[&ok]), (PASSED, "减少 2417.5265".into()));
        assert_eq!(of(&[&ok, &no]), (UNSURE, "没看到：英文提示（没有英文界面）".into()));
        assert_eq!(of(&[&ok, &bad]), (FAILED, "预期手续费 0，实际手续费 0.0001".into()));
        assert_eq!(of(&[&no, &bad, &ok]), (FAILED, "预期手续费 0，实际手续费 0.0001。没看到：英文提示（没有英文界面）".into()), "不符合的优先");
        // 没写看到了什么，说符合、不符合都不算
        assert_eq!(of(&[&ok, &check("总计", " ", Match)]), (UNSURE, "没看到：总计（没写看到了什么）".into()));
        assert_eq!(of(&[&check("总计", "", Mismatch)]).0, UNSURE);
        assert_eq!(conclude(&[]).0, UNSURE);
    }

    #[test]
    fn the_schema_and_the_report_agree() {
        let schema: serde_json::Value = serde_json::from_str(&schema()).unwrap();
        let results = &schema["properties"]["cases"]["items"]["properties"]["checks"]["items"]["properties"]["result"]["enum"];
        for r in results.as_array().unwrap() {
            serde_json::from_value::<Seen>(r.clone()).unwrap();
        }
        assert_eq!(results.as_array().unwrap().len(), 3);
        let r: Report = serde_json::from_value(json!({"cases": [{"id": "C-甲-001", "checks": [{"expect": "a", "saw": "b", "result": "没看到"}]}], "unavailable": ""})).unwrap();
        assert_eq!(r.cases[0].checks[0].result, Seen::NotSeen);
    }
}
