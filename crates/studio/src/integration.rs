//! 集成测试按端来测：清单怎么来，测哪些、分几批，产品起没起来。真的测在 [`crate::ai_test`]。
//! 见 docs/design-integration-test.md。这里的检查都不调用模型：没准备好就不花钱。

pub mod manifest;

use crate::cases::{self, Scope};
use crate::flow::Observer;
use crate::role::Role;
use crate::session::Approver;
use crate::twin::{self, Compared};
use anyhow::{Context, Result, bail};
use crewforge_store::app::{AppData, Event, Project};
use crewforge_store::repo::{Case, CaseKind};
use manifest::{Environment, Manifest, Ready, SUPPORTED};
use serde::Serialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;

const DRAFTED: &str = "integration_drafted";
const DRAFT_FAILED: &str = "integration_draft_failed";
const ENABLED: &str = "integration_enabled";
const REFUSED: &str = "integration_refused";
/// 一批最多几条：再多，越到后面越粗略
const BATCH: usize = 20;
const CHECK_LIMIT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Default, Serialize)]
pub struct View {
    /// 项目里已经有清单
    pub ready: bool,
    /// 起草、验证没成，或清单读不出来的原因
    pub error: String,
    /// 等你确认的
    pub draft: Option<Manifest>,
    pub compared: Option<Compared>,
}

fn events_of(app: &AppData, project: &Project) -> Result<Vec<Event>> {
    Ok(app.events()?.events.into_iter().filter(|e| e.project_id.as_deref() == Some(project.id.as_str()) && e.kind.starts_with("integration_")).collect())
}

pub fn view(app: &AppData, project: &Project) -> Result<View> {
    let mut view = View::default();
    let events = events_of(app, project)?;
    if let Some(e) = events.last().filter(|e| e.kind != ENABLED) {
        view.error = e.data["error"].as_str().unwrap_or_default().into();
        // 验证没过、重新起草没成的，上一份草稿还在
        let drafted = events.iter().rev().take_while(|e| e.kind != ENABLED).find(|e| e.kind == DRAFTED);
        view.draft = drafted.and_then(|e| serde_json::from_value(e.data["manifest"].clone()).ok());
        view.compared = drafted.and_then(|e| serde_json::from_value(e.data["compared"].clone()).ok());
    }
    match manifest::load(&project.path) {
        Ok(found) => view.ready = found.is_some(),
        Err(e) => view.error = format!("{e:#}"),
    }
    Ok(view)
}

// ---- 测什么 ----

/// 测哪些。
#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    pub scope: Scope,
    /// 只测没测过的和没通过的
    pub left: bool,
    /// 只测第一批，看看花费再说
    pub first: bool,
}

impl From<Scope> for Ask {
    fn from(scope: Scope) -> Self {
        Ask { scope, left: false, first: false }
    }
}

/// 一批：一个会话测完。
#[derive(Debug, Clone)]
pub struct Batch {
    pub feature: String,
    /// 这一批用到的全部端；每条各用哪些看清单
    pub surfaces: Vec<String>,
    pub cases: Vec<Case>,
}

/// 测不了的，和原因。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Blocked {
    pub count: usize,
    pub reason: String,
    /// 环境没起来时，怎么启动
    pub start: Vec<String>,
    pub note: String,
}

pub struct Plan {
    pub manifest: Manifest,
    /// 项目自己的测试说明，原文
    pub guides: String,
    pub batches: Vec<Batch>,
    pub blocked: Vec<Blocked>,
}

/// 给界面确认用的。
#[derive(Debug, Clone, Serialize)]
pub struct Preview {
    pub batches: Vec<Shown>,
    pub blocked: Vec<Blocked>,
    /// 开测前你要先在浏览器里登录好的
    pub logins: Vec<Login>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Login {
    pub surface: String,
    pub url: String,
    pub account: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Shown {
    pub feature: String,
    pub surfaces: Vec<String>,
    pub count: usize,
}

pub async fn preview(app: &AppData, project: &Project, ask: &Ask) -> Result<Preview> {
    let plan = plan(app, project, &project.path, ask).await?;
    let mut logins = Vec::new();
    for s in plan.manifest.surfaces.iter().filter(|s| s.kind == "web" && plan.batches.iter().any(|b| b.surfaces.contains(&s.name))) {
        for a in plan.manifest.accounts.iter().filter(|a| a.how == "login" && s.accounts.contains(&a.name)) {
            logins.push(Login { surface: s.name.clone(), url: s.url.clone(), account: a.name.clone() });
        }
    }
    let batches = plan.batches.iter().map(|b| Shown { feature: b.feature.clone(), surfaces: b.surfaces.clone(), count: b.cases.len() }).collect();
    Ok(Preview { batches, blocked: plan.blocked, logins })
}

/// 挑出要测的，一个业务功能一批，太多才拆；端不支持、没写在哪测、环境没起来的不进批次，写明原因。`root`：读哪里的用例和清单。
pub async fn plan(app: &AppData, project: &Project, root: &Path, ask: &Ask) -> Result<Plan> {
    let manifest = manifest::load(root)?.context("还没有集成测试清单：先在“业务用例”页让架构师和测试整理一份，写明产品有哪些端、怎么算启动好了")?;
    let guides = manifest::guides(&manifest, root)?;
    let engine = crate::role::load_config(app.root(), Role::Tester)?.engine;
    if !matches!(engine.as_str(), "claude" | "codex") {
        bail!("集成测试只支持 Claude 和 Codex，测试角色现在用的是 {engine}：请在“模型”页换一个");
    }
    let results = if ask.left { crate::ai_test::events_of(app, project)? } else { Vec::new() };
    let mut batches: Vec<Batch> = Vec::new();
    let mut blocked: Vec<Blocked> = Vec::new();
    let mut block = |reason: String, env: Option<&Environment>| match blocked.iter_mut().find(|b| b.reason == reason) {
        Some(b) => b.count += 1,
        None => blocked.push(Blocked { count: 1, reason, start: env.map(|e| e.start.clone()).unwrap_or_default(), note: env.map(|e| e.start_note.clone()).unwrap_or_default() }),
    };
    let mut checked: Vec<(String, Vec<String>)> = Vec::new();
    let mut any = false;
    let mut features = cases::by_feature(root)?;
    // 有的要先测（单点坏了，链条没法测），按清单写的顺序；没写到的排在后面
    features.sort_by_key(|(f, _)| manifest.order.iter().position(|o| o == f).unwrap_or(usize::MAX));
    for (feature, cases) in features {
        for case in cases.into_iter().filter(|c| c.kind == CaseKind::Integration && ask.scope.includes(c)) {
            any = true;
            if ask.left && crate::ai_test::latest(&results, &case.id).result == crate::ai_test::PASSED {
                continue;
            }
            let surfaces = manifest.places(&feature, &case.id, &case.surfaces);
            if surfaces.is_empty() {
                block(format!("“{feature}”没写在哪个端测（在 {} 的 cases 里加上，或在用例里写“端：”）", manifest::FILE), None);
                continue;
            }
            if let Some(unknown) = surfaces.iter().find(|s| manifest.surface(s).is_none()) {
                block(format!("用例写的端“{unknown}”清单里没有"), None);
                continue;
            }
            let on: Vec<_> = surfaces.iter().filter_map(|s| manifest.surface(s)).collect();
            if let Some(s) = on.iter().find(|s| !SUPPORTED.contains(&s.kind.as_str())) {
                let kind = manifest::KINDS.iter().find(|k| k.0 == s.kind).map_or("", |k| k.1);
                block(format!("“{}”是{kind}，AI 现在还不会测，要你自己测", s.name), None);
                continue;
            }
            if let Some(s) = on.iter().find(|s| s.kind == "mobile")
                && let Err(e) = phone(app.root(), project, root)
            {
                block(format!("“{}”还不能编译：{e:#}", s.name), None);
                continue;
            }
            let mut down = None;
            for s in &on {
                if !checked.iter().any(|(n, _)| *n == s.environment) {
                    let env = manifest.environments.iter().find(|e| e.name == s.environment).with_context(|| format!("清单里没有环境 {}", s.environment))?;
                    checked.push((env.name.clone(), not_ready(root, env).await?));
                }
                if let Some((name, why)) = checked.iter().find(|(n, why)| *n == s.environment && !why.is_empty()) {
                    down = Some((format!("“{name}”没准备好：{}", why.join("；")), name.clone()));
                    break;
                }
            }
            if let Some((reason, name)) = down {
                block(reason, manifest.environments.iter().find(|e| e.name == name));
                continue;
            }
            // 同一个功能的用例常要用同一个账户连着做（比如最后一条对前面几条的总账），用的端不同也不拆开
            if batches.last().is_none_or(|b| b.feature != feature || b.cases.len() == BATCH) {
                batches.push(Batch { feature: feature.clone(), surfaces: Vec::new(), cases: Vec::new() });
            }
            let batch = batches.last_mut().context("没有批次")?;
            batch.surfaces.extend(surfaces.iter().filter(|s| !batch.surfaces.contains(s)).cloned().collect::<Vec<_>>());
            batch.cases.push(case);
        }
    }
    if !any {
        bail!("主分支上没有要让 AI 测的“集成”用例");
    }
    if batches.is_empty() && blocked.is_empty() {
        bail!("都通过了，没有剩下的");
    }
    if ask.first {
        batches.truncate(1);
    }
    Ok(Plan { manifest, guides, batches, blocked })
}

/// 环境哪里没准备好；全好了是空。
pub async fn not_ready(root: &Path, env: &Environment) -> Result<Vec<String>> {
    let mut found = Vec::new();
    for r in &env.ready {
        if let Some(why) = failed(root, r).await? {
            found.push(format!("{}（{why}）", r.name));
        }
    }
    Ok(found)
}

/// 正在运行的是哪一版：清单里 `version` 命令的输出；没写、没成功是空，表示不知道。
pub async fn version(root: &Path, env: &Environment) -> Result<String> {
    if env.version.trim().is_empty() {
        return Ok(String::new());
    }
    let out = crewforge_engine::command::run(root, &env.version, CHECK_LIMIT).await?;
    Ok(if out.code == Some(0) { out.text.trim().to_string() } else { String::new() })
}

async fn failed(root: &Path, r: &Ready) -> Result<Option<String>> {
    if r.http.is_empty() {
        let out = crewforge_engine::command::run(root, &r.command, CHECK_LIMIT).await?;
        let last = out.text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default().trim().chars().take(120).collect::<String>();
        return Ok(match out.code {
            Some(0) => None,
            None => Some(format!("`{}` 跑了 {} 秒没结束", r.command, CHECK_LIMIT.as_secs())),
            Some(_) => Some(if last.is_empty() { "没通过".into() } else { last }),
        });
    }
    // 不跟着跳转走：可能跳到别的网站
    let argv = ["curl", "-s", "-o", "/dev/null", "-m", "5", "--noproxy", "*", "-w", "%{http_code}", &r.http].map(String::from);
    let out = crewforge_engine::command::run_args(root, &argv, &[], CHECK_LIMIT).await?;
    let code: u32 = out.text.trim().parse().unwrap_or(0);
    Ok(match code {
        0 => Some(format!("{} 连不上", r.http)),
        // 要登录的首页回 401、403 也说明服务在
        200..=399 | 401 | 403 => None,
        _ => Some(format!("{} 返回 {code}", r.http)),
    })
}

// ---- 清单怎么来 ----

fn kind() -> twin::Kind<Manifest> {
    twin::Kind { what: "集成测试清单", source: "文档", purpose: "integration_draft", fields: fields(), problems: manifest::problems, differences: manifest::differences }
}

/// 架构师和测试各自读文档写一份，系统比对，再给你确认。只看不改；没成只记原因、返回 Ok。
pub async fn draft<A: Approver>(app: &mut AppData, project: &Project, comment: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let first = brief(app, project, comment, true)?;
    let second = brief(app, project, comment, false)?;
    match twin::draft(app, project, &kind(), &first, &second, approver, observer).await? {
        Ok(made) => app.append_event(DRAFTED, Some(&project.id), json!({"manifest": made.found, "error": "", "compared": made.compared}))?,
        Err(error) => app.append_event(DRAFT_FAILED, Some(&project.id), json!({"error": error}))?,
    }
    observer.changed();
    Ok(())
}

/// 你确认了：检查命令都运行得起来（产品没起来没关系），再写进项目并提交。
pub async fn enable(app: &mut AppData, project: &Project, observer: &dyn Observer) -> Result<()> {
    let result = async {
        let found = view(app, project)?.draft.context("没有等你确认的集成测试清单")?;
        let problems = manifest::problems(&found, &project.path);
        if !problems.is_empty() {
            bail!("清单和现在的项目对不上了，请重新整理：\n- {}", problems.join("\n- "));
        }
        for r in found.environments.iter().flat_map(|e| &e.ready).filter(|r| !r.command.is_empty()) {
            let out = crewforge_engine::command::run(&project.path, &r.command, CHECK_LIMIT).await?;
            // 126、127：没有这个命令，或不能执行
            if matches!(out.code, Some(126 | 127)) {
                bail!("检查“{}”的命令运行不了：{}\n{}", r.name, r.command, crate::implement::tail(&out.text));
            }
        }
        twin::install(project, manifest::FILE, &found, "接入集成测试清单：写明有哪些端、怎么算启动好了").await?;
        app.append_event(ENABLED, Some(&project.id), json!({"manifest": found}))
    }
    .await;
    if let Err(e) = &result {
        app.append_event(REFUSED, Some(&project.id), json!({"error": format!("{e:#}")}))?;
    }
    observer.changed();
    result
}

/// `history`：带上上一份没通过的原因（只给架构师）。
fn brief(app: &AppData, project: &Project, comment: &str, history: bool) -> Result<String> {
    let before = events_of(app, project)?.into_iter().rev().find(|e| e.kind == REFUSED || e.kind == ENABLED).filter(|e| history && e.kind == REFUSED);
    let before = before.map(|e| format!("\n\n上一份清单没通过，原因：\n{}", e.data["error"].as_str().unwrap_or_default())).unwrap_or_default();
    let comment = if comment.trim().is_empty() { String::new() } else { format!("\n\n提出人的意见：{comment}") };
    let features = manifest::features(&project.path);
    let features = if features.is_empty() { "还没有用例，cases 不写。".to_string() } else { format!("业务功能有：{}，每个都要写。", features.join("、")) };
    Ok(format!(
        "以后集成测试由 AI 测试员对照用例操作真实的产品，系统在开测前先检查产品起没起来。请把项目文档里的约定整理成一份集成测试清单。只看不改任何文件，不要启动产品，不要运行测试。\n\n\
         读这些：总体设计（docs/技术设计/总体设计.md）技术栈表里“集成测试”一行和它的说明、技术地图（docs/技术地图.md）的命令一节、docs/用例/ 里每份用例的前置和步骤，和它们指到的启动脚本、测试说明。\
         项目里可能已经有人这样测过：找一找讲怎么操作产品、怎么读结果、踩过哪些坑的说明（docs/、rules/、.claude/skills/ 等目录，包括它们引用的文件），逐份打开看过再决定写不写进 guides。\n\n\
         回复最后用一个 ```json 代码块写清单。{}\n\n{features}\
         按用例的步骤判断在哪个端测，不要按名字猜。拿不准的在代码块前面说明。{before}{comment}",
        fields()
    ))
}

/// 清单各字段怎么写。
fn fields() -> String {
    "字段如下（没有的整项不写，不要加别的字段）：\n\
     - environments：产品要跑成什么样，每项：\n\
     · name：如“本地整套”。会改数据、要单独环境的用例（恢复、回拨等），给它另写一个环境。\n\
     · ready：怎么算启动好了，数组，每项 name（给人看的短句，如“用户端打得开”）加 http（本机网址，打得开就算过）或 command（在仓库根目录运行，退出码 0 算过，几秒内要结束，只查不改）二选一。\
     端用到的每个服务都要查到：只查首页，后端没起来也会通过。\n\
     · version：输出正在运行的是哪个版本的命令，同一版每次输出要一样（不要带时间、运行时长），没有就不写。start：按顺序启动产品的命令，数组。start_note：要多久、占多少内存、先要准备什么。\n\
     - surfaces：用户接触产品的地方（端），每项：\n\
     · name：如“用户端网页”。kind：web（网页）、api（没有界面、由程序调用的后端接口）、cli（命令行）、mobile（手机应用）、desktop（桌面应用）。environment：用哪个环境。\n\
     · 有界面的端就从界面测，不要因为它调用后端就再写一个 api；api 只给本来就是给别的程序调用的接口。\n\
     · url：web 和 api 必写，只能是本机地址。accounts：用到哪些账号的 name。guide：接口说明等文档的路径，没有就不写。\n\
     - accounts：每项 name、how、note。how 写 register（AI 自己注册本地测试账户）、login（提出人先在 Crewforge 的浏览器里登录好，AI 只用登录状态，拿不到密码，也不能自己登录；如管理员）或 secret（接口密钥）。不要写密码、密钥本身；文档里写的是别的登录办法时，照这里的意思改写 note。\n\
     - cases：对象，业务功能名（docs/用例/ 下的文件名，不带 .md）对应端的 name 数组。要在几个端之间来回看的写几个。手机端由系统编译装进虚拟 iPhone 来测，编译命令在 dev-mobile.json 里，不用写进清单。\
     一条用例要等它的每个端的环境都准备好才能测，所以默认只写这个功能大多数用例用得到的端；个别用例多用或少用端、或要单独环境的，再用用例编号写一项（如 \"C-下单-007\": [\"后台网页\"]），它代替默认的。\n\
     - order：先测哪些业务功能，按顺序写名字。文档写了先后、或有的功能坏了别的就没法测时才写。系统按它一批一批测，每批是单独的会话，互相看不到。\n\
     - guides：项目自己写的、测试的人动手前要看的说明（怎么操作、怎么读结果、环境怎么切换、踩过哪些坑），文件路径数组。系统会把原文交给测试员，不要写用例、报告模板和很长的总览；没有就不写。\n\
     - rules：项目自己的测试规矩，每条一句，guides 里已经写清楚的不用再抄，如“只测本机，不碰测试服务器”。"
        .into()
}

/// 能不能编译要测的手机应用；不能就说明差什么。`root`：代码在哪。
fn phone(data_root: &Path, project: &Project, root: &Path) -> Result<()> {
    crewforge_engine::debug::host(data_root)?.check_mobile(&tools(data_root, project)?, root)
}

/// 集成测试用的标签页和虚拟 iPhone，都放在专用工作区名下。登记浏览器能打开的地址，返回它的目录（不一定已经建了）。
pub fn tools(data_root: &Path, project: &Project) -> Result<PathBuf> {
    let sites = manifest::load(&project.path)?.map(|m| m.sites()).unwrap_or_default();
    let dir = crewforge_engine::workspace::WorkspaceManager::new(data_root).worktree_path(&project.path, crate::session::AI_TEST);
    crewforge_engine::debug::host(data_root)?.set_sites(&dir, &sites)?;
    Ok(dir)
}
