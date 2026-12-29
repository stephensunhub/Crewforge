//! 对话模式（设计第 5.2 节）：小改动由一个开发会话直接做完，系统检查后合并，超出小事范围就转成需求。
//!
//! 一个项目同时只有一个对话；它有自己的工作区和分支 `vibe/<n>`，可以连续追问。状态都从事件里读。
//! 检查通过且没有要人看的东西就直接合并；改了用例或检查配置时停下给人看；
//! 改到高风险路径（quality-gates.json 的 `protected`）、开发说超出范围、检查连续两次没过时只能转需求或丢弃。

use crate::flow::{self, Observer, Summary};
use crate::implement::{self, Work};
use crate::role::{self, Role, RoleConfig};
use crate::session::{self, Approver, Mode, Request, git};
use anyhow::{Context, Result, bail};
use crewforge_engine::workspace::Bulk;
use crewforge_store::app::{AppData, Event, Project};
use crewforge_store::repo::Repo;
use serde::Serialize;
use serde_json::{Value, json};

pub const OPEN: &str = "进行中";
pub const REVIEW: &str = "待审";
pub const ESCALATE: &str = "需升级";
/// 开发用这个开头表示超出小事范围。
const TOO_BIG: &str = "需要转 spec";
/// 检查连续几次没过就不再让它改。
const ATTEMPTS: usize = 2;

#[derive(Debug, Clone, Serialize)]
pub struct Message {
    /// 人 | 开发 | 系统
    pub from: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct View {
    /// 当前对话编号（v1）；没有进行中的对话时为空
    pub id: String,
    pub status: String,
    /// 停在待审或需升级的原因
    pub reason: String,
    /// 最近一次执行失败的原因
    pub error: String,
    pub messages: Vec<Message>,
    /// 还没合并的改动里涉及的用例文件
    pub cases: Vec<String>,
    pub waivers: Vec<String>,
    /// 项目已接单元测试命令，可以用对话改
    pub ready: bool,
    /// 高风险路径清单；空表示没有高风险拦截
    pub protected: Vec<String>,
    /// 等人决定时的改动内容，由宿主按需填
    pub diff: String,
    /// 这个项目的对话单独选的引擎和模型；引擎为空表示跟随开发角色
    pub pick: Pick,
    /// 下一次发话实际会用的
    pub using: Pick,
    /// 这个对话上一次执行用的引擎；还没执行过是空。和 `using` 不同就是换了厂商，会话接不上
    pub last_engine: String,
    /// 工作区里成批的缓存文件，按目录汇总
    pub caches: Vec<Bulk>,
    /// 刚清掉缓存，还没接着做：写好的改动没提交，要人再说一句
    pub cleared: bool,
}

/// 对话用的引擎和模型。按项目记住，只影响对话，不改“模型”页给角色的配置。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Pick {
    pub engine: String,
    /// 空表示不指定，由命令行决定
    pub model: String,
}

fn events_of(app: &AppData, project: &Project) -> Result<Vec<Event>> {
    Ok(app.events()?.events.into_iter().filter(|e| e.project_id.as_deref() == Some(project.id.as_str()) && e.kind.starts_with("vibe_")).collect())
}

fn number(chat: &str) -> u32 {
    chat.trim_start_matches('v').parse().unwrap_or(0)
}

/// 还开着的对话。
pub(crate) fn open(app: &AppData, project: &Project) -> Result<Option<String>> {
    Ok(current(&events_of(app, project)?))
}

/// 还没结束的对话编号。
fn current(events: &[Event]) -> Option<String> {
    let at = events.iter().rposition(|e| e.kind == "vibe_message" || e.kind == "vibe_reopened")?;
    let last = events[at].data["chat"].as_str()?;
    // 结束过又接着聊的，看最后一次说话或接回来之后有没有再结束
    let closed = events[at..].iter().any(|e| e.kind == "vibe_closed" && e.data["chat"] == last);
    (!closed).then(|| last.to_string())
}

fn state_of<'a>(events: &'a [Event], chat: &str) -> Option<&'a Value> {
    events.iter().rev().find(|e| e.kind == "vibe_state" && e.data["chat"] == chat).map(|e| &e.data)
}

fn status_of(events: &[Event], chat: &str) -> String {
    state_of(events, chat).and_then(|s| s["status"].as_str()).unwrap_or(OPEN).to_string()
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect()
}

/// 高风险路径清单。读主分支上的，对话里改不掉它。
fn protected_patterns(project: &Project) -> Result<Vec<String>> {
    let text = std::fs::read_to_string(project.path.join("quality-gates.json")).context("无法读取 quality-gates.json")?;
    let all: Value = serde_json::from_str(&text).context("quality-gates.json 格式有误")?;
    Ok(strings(&all["protected"]))
}

/// 要给人看的豁免：还没合并的，加上最近一次合并带进去的；再提新要求时已合并的不再列。
fn pending_waivers(app: &AppData, project: &Project, chat: &str) -> Result<Vec<String>> {
    let mut waivers = Vec::new();
    let mut merged = false;
    for e in app.events()?.events.into_iter().filter(|e| e.project_id.as_deref() == Some(project.id.as_str())) {
        let ours = e.data["chat"] == chat || e.data["requirement"] == chat;
        match e.kind.as_str() {
            "vibe_merged" if ours => merged = true,
            "vibe_message" if ours && merged && e.data["from"] == "人" => {
                waivers.clear();
                merged = false;
            }
            "waiver" if ours => waivers.extend(e.data["text"].as_str().map(str::to_string)),
            _ => {}
        }
    }
    Ok(waivers)
}

pub fn view(app: &AppData, project: &Project) -> Result<View> {
    let events = events_of(app, project)?;
    let id = current(&events).unwrap_or_default();
    let state = state_of(&events, &id);
    let messages = events
        .iter()
        .filter(|e| e.kind == "vibe_message" && e.data["chat"] == id.as_str())
        .map(|e| Message { from: e.data["from"].as_str().unwrap_or_default().into(), text: e.data["text"].as_str().unwrap_or_default().into() })
        .collect();
    let waivers = pending_waivers(app, project, &id)?;
    let pick = picked(&events);
    let using = config(app, &pick)?;
    let last_engine = if id.is_empty() {
        String::new()
    } else {
        let all = app.events()?.events;
        let last = all.iter().rev().find(|e| e.kind == "run_started" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["target"] == id.as_str());
        last.and_then(|e| e.data["engine"].as_str()).unwrap_or_default().to_string()
    };
    Ok(View {
        using: Pick { engine: using.engine, model: using.model },
        pick,
        last_engine,
        caches: if id.is_empty() { Vec::new() } else { flow::caches_of(app, project, &id) },
        cleared: !id.is_empty() && flow::just_cleared(app, project, &id)?,
        status: if id.is_empty() { String::new() } else { status_of(&events, &id) },
        reason: state.and_then(|s| s["reason"].as_str()).unwrap_or_default().into(),
        error: if id.is_empty() { String::new() } else { flow::stopped_because(app, project, &id)?.unwrap_or_default() },
        messages,
        cases: state.map(|s| strings(&s["cases"])).unwrap_or_default(),
        waivers,
        ready: implement::gate(&project.path)?.is_some(),
        protected: protected_patterns(project)?,
        diff: String::new(),
        id,
    })
}

fn picked(events: &[Event]) -> Pick {
    let last = events.iter().rev().find(|e| e.kind == "vibe_pick");
    let field = |key: &str| last.and_then(|e| e.data[key].as_str()).unwrap_or_default().to_string();
    Pick { engine: field("engine"), model: field("model") }
}

/// 选对话用的引擎和模型；引擎传空就恢复跟随开发角色。
pub fn pick(app: &mut AppData, project: &Project, engine: &str, model: &str) -> Result<()> {
    let model = if engine.is_empty() { "" } else { model.trim() };
    if !engine.is_empty() && !role::ENGINES.contains(&engine) {
        bail!("引擎只能是 {}", role::ENGINES.join("、"));
    }
    app.append_event("vibe_pick", Some(&project.id), json!({"engine": engine, "model": model}))
}

/// 对话实际用的配置：单独选了就用选的，没选跟随开发角色。
fn config(app: &AppData, pick: &Pick) -> Result<RoleConfig> {
    let developer = role::load_config(app.root(), Role::Developer)?;
    if pick.engine.is_empty() {
        return Ok(developer);
    }
    // 可执行文件的路径是给开发角色那个引擎配的，换了引擎就按默认找
    let program = if pick.engine == developer.engine { developer.program } else { String::new() };
    Ok(RoleConfig { engine: pick.engine.clone(), model: pick.model.clone(), program })
}

/// 带给新厂商的旧对话最多这么长（字符）；从最近的往前留
const CARRY: usize = 12_000;
const CARRY_EACH: usize = 2_000;

/// 当前引擎的会话没见过的那部分对话（中间换过厂商，或上次没建成会话）。最后一条是这次要说的，不算。
fn missed(events: &[Event], project: &Project, chat: &str, engine: &str) -> Vec<Message> {
    let mut unseen: Vec<Message> = Vec::new();
    // 正在说话的是当前引擎的会话：它自己的回复和系统给它的话它都知道
    let mut own = false;
    for e in events.iter().filter(|e| e.project_id.as_deref() == Some(project.id.as_str())) {
        match e.kind.as_str() {
            "run_started" if e.data["target"] == chat && e.data["engine"] != engine => own = false,
            "session_ready" if e.data["target"] == chat && e.data["engine"] == engine => {
                own = true;
                unseen.clear();
            }
            "vibe_message" if e.data["chat"] == chat => {
                let message = Message { from: e.data["from"].as_str().unwrap_or_default().into(), text: e.data["text"].as_str().unwrap_or_default().into() };
                if !own || message.from == "人" {
                    unseen.push(message);
                }
            }
            _ => {}
        }
    }
    unseen.pop();
    unseen
}

/// 会话接不上时，把没见过的对话和已经改的文件写在这次的话前面。
fn carry(unseen: &[Message], changed: &[String], message: &str) -> String {
    let mut kept: Vec<String> = Vec::new();
    let mut size = 0;
    for m in unseen.iter().rev() {
        let short: String = m.text.chars().take(CARRY_EACH).collect();
        let cut = if short.len() < m.text.len() { "…（后面省略）" } else { "" };
        let line = format!("【{}】{short}{cut}", if m.from == "人" { "提出人" } else { &m.from });
        size += line.chars().count();
        if size > CARRY {
            kept.push("（更早的省略）".into());
            break;
        }
        kept.push(line);
    }
    kept.reverse();
    let files = if changed.is_empty() { "（没有还没合并的改动）".to_string() } else { changed.join("、") };
    format!("你接手一个进行到一半的对话，之前由别的模型在做。前面的对话：\n\n{}\n\n工作区里已经改了、还没合并的文件：{files}。先看这些改动再接着做，不要重来。\n\n提出人现在说：\n{message}", kept.join("\n\n"))
}

fn say(app: &mut AppData, project: &Project, chat: &str, from: &str, text: &str) -> Result<()> {
    // 人的话和开发的回复已经在执行记录里，这里只补系统消息
    if from == "系统" {
        crate::transcript::append(app.root(), &project.id, chat, "note", "", json!({"text": text}))?;
    }
    app.append_event("vibe_message", Some(&project.id), json!({"chat": chat, "from": from, "text": text}))
}

fn set_state(app: &mut AppData, project: &Project, chat: &str, status: &str, reason: &str, extra: Value) -> Result<()> {
    let mut data = json!({"chat": chat, "status": status, "reason": reason});
    if let (Some(data), Some(extra)) = (data.as_object_mut(), extra.as_object()) {
        data.extend(extra.clone());
    }
    app.append_event("vibe_state", Some(&project.id), data)
}

/// 能不能往对话里发话。只读，宿主在开始后台执行前先调，不行就直接报给点按钮的那一页
///（后台执行出错只能记在对话里，这时对话可能还不存在，人看到的就是“点了没反应”）。
pub fn check_send(app: &AppData, project: &Project) -> Result<()> {
    if implement::gate(&project.path)?.is_none() {
        bail!("项目还没接单元测试命令，不能用对话改。先在“总体设计”里按总体设计创建骨架需求，搭好测试框架后就能用对话改");
    }
    let events = events_of(app, project)?;
    if current(&events).is_some_and(|chat| status_of(&events, &chat) == ESCALATE) {
        bail!("对话模式里的对话超出了小改动范围（需升级），先把它转成需求或丢弃");
    }
    Ok(())
}

/// 能不能把这个 bug 交给开发修。只读，用法同 `check_send`。
pub fn check_fix_bug(app: &AppData, project: &Project, bug: &str) -> Result<()> {
    check_send(app, project)?;
    let found = Repo::open(&project.path)?.bug(bug)?;
    if found.status != crate::bugs::OPEN {
        bail!("{bug} 现在是“{}”，只有未修复的才能交给开发", found.status);
    }
    Ok(())
}

/// 说一句要改什么；没有进行中的对话时开一个新的。
pub async fn send<A: Approver>(app: &mut AppData, project: &Project, message: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    check_send(app, project)?;
    let events = events_of(app, project)?;
    let chat = match current(&events) {
        Some(chat) => chat,
        None => format!("v{}", events.iter().filter_map(|e| e.data["chat"].as_str()).map(number).max().unwrap_or(0) + 1),
    };
    say(app, project, &chat, "人", message)?;
    observer.changed();
    let result = turn(app, project, &chat, message, approver, observer).await;
    flow::record(app, project, &chat, result, observer)
}

async fn turn<A: Approver>(app: &mut AppData, project: &Project, chat: &str, message: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let work = Work::open(app, project, chat).await?;
    // 上次执行中断留下改动时先不并主分支，让开发接着处理
    if git(&work.worktree, &["status", "--porcelain"]).await?.is_empty() {
        implement::sync_with_base(&work).await?;
    }
    // 一次发话从头到尾用同一个引擎；中途改选择的从下一次开始
    let config = config(app, &picked(&events_of(app, project)?))?;
    let unseen = missed(&app.events()?.events, project, chat, &config.engine);
    let mut instruction = if unseen.is_empty() {
        message.to_string()
    } else {
        let mut changed = unmerged(&work).await?;
        changed.extend(git(&work.worktree, &["status", "--porcelain"]).await?.lines().filter_map(|l| l.get(3..)).map(str::to_string));
        changed.sort();
        changed.dedup();
        carry(&unseen, &changed, message)
    };
    // 从最后一次检查到合进去一直占着，和需求的合并一个一个来
    let mut _merging = None;
    for attempt in 1..=ATTEMPTS {
        let request = Request { project, target: chat, role: Role::Developer, instruction: &instruction, mode: Mode::Vibe, purpose: "vibe" };
        let out = session::run_as(app, &request, config.clone(), approver, &|event| observer.event(Role::Developer, event)).await?;
        if out.result.is_error {
            bail!("开发的会话以错误结束：{}", out.result.error_reason());
        }
        say(app, project, chat, "开发", &out.result.text)?;
        observer.changed();
        if !out.forbidden.is_empty() {
            // 改了对话里不能改的文件（比如总体设计）：会话没提交，改动都留在工作区。不能改的还原，其余的留着，下一轮一起提交；
            // 不处理的话每一轮都被退回、合并时又被“工作区不干净”挡住
            flow::discard(&work.worktree, &out.forbidden).await?;
            let note = format!("开发改了对话里不能改的文件，已经还原：{}", out.forbidden.join("、"));
            say(app, project, chat, "系统", &note)?;
            if attempt == ATTEMPTS {
                return set_state(app, project, chat, ESCALATE, &format!("{note}。连续 {ATTEMPTS} 次都要改，超出小改动范围"), json!({}));
            }
            instruction = format!("{note}。这些文件在对话里不能改（总体设计只有架构会话能改），只改别的文件，把要做的事重新做完：\n{message}");
            continue;
        }
        if out.result.text.trim_start().starts_with(TOO_BIG) {
            let why = out.result.text.trim_start().trim_start_matches(TOO_BIG).trim_start_matches(['：', ':']).trim();
            return set_state(app, project, chat, ESCALATE, &format!("开发认为超出小改动范围：{why}"), json!({}));
        }
        implement::note_waivers(app, &work, &out).await?;
        let changed = unmerged(&work).await?;
        if changed.is_empty() {
            return set_state(app, project, chat, OPEN, "", json!({}));
        }
        if let Some(reason) = high_risk(project, &changed).await? {
            return set_state(app, project, chat, ESCALATE, &reason, json!({"risk": true}));
        }
        let mut problem = implement::check_green(&work, observer).await?;
        if problem.is_none() {
            let turn = work.turn(crate::turn::Queue::Merge, observer).await?;
            // 改和检查的时候别的需求可能合进来了：两边合在一起再检查一次
            if implement::behind(&work).await? {
                implement::sync_with_base(&work).await?;
                problem = implement::check_green(&work, observer).await?;
            }
            _merging = Some(turn);
        }
        if problem.is_some() {
            _merging = None;
        }
        match problem {
            None => break,
            Some(problem) if attempt == ATTEMPTS => {
                return set_state(app, project, chat, ESCALATE, &format!("检查连续 {ATTEMPTS} 次没通过：{problem}"), json!({}));
            }
            Some(problem) => {
                instruction = format!("系统检查没通过，请改：\n{problem}");
                say(app, project, chat, "系统", &instruction)?;
            }
        }
    }

    let changed = unmerged(&work).await?;
    let cases: Vec<String> = changed.iter().filter(|p| p.starts_with("docs/用例/")).cloned().collect();
    let configs: Vec<&str> = changed.iter().filter(|p| role::is_protected(p)).map(String::as_str).collect();
    let mut reasons = Vec::new();
    if !cases.is_empty() {
        reasons.push(format!("改了用例：{}", cases.join("、")));
    }
    if !configs.is_empty() {
        reasons.push(format!("改了检查配置：{}", configs.join("、")));
    }
    if reasons.is_empty() {
        return merge(app, project, &work, chat).await;
    }
    set_state(app, project, chat, REVIEW, &reasons.join("；"), json!({"cases": cases}))
}

/// 看过改动后同意合并。
pub async fn accept(app: &mut AppData, project: &Project, observer: &dyn Observer) -> Result<()> {
    let events = events_of(app, project)?;
    let chat = current(&events).context("没有进行中的对话")?;
    if status_of(&events, &chat) != REVIEW {
        bail!("现在没有等你看的改动");
    }
    let result = async {
        let work = Work::open(app, project, &chat).await?;
        flow::ensure_clean(&work.worktree).await?;
        let _turn = work.turn(crate::turn::Queue::Merge, observer).await?;
        // 看改动期间主分支可能变了，合并前重新检查
        implement::sync_with_base(&work).await?;
        if let Some(reason) = high_risk(project, &unmerged(&work).await?).await? {
            return set_state(app, project, &chat, ESCALATE, &reason, json!({"risk": true}));
        }
        if let Some(problem) = implement::check_green(&work, observer).await? {
            bail!("{problem}");
        }
        merge(app, project, &work, &chat).await
    }
    .await;
    flow::record(app, project, &chat, result, observer)
}

/// 接着之前的某个对话聊：它变回当前对话，下一句话带着它原来的上下文。现在这个放到一边，不结束。
pub fn reopen(app: &mut AppData, project: &Project, chat: &str) -> Result<()> {
    let events = events_of(app, project)?;
    if !events.iter().any(|e| e.kind == "vibe_message" && e.data["chat"] == chat) {
        bail!("没有这个对话：{chat}");
    }
    if current(&events).as_deref() != Some(chat) {
        app.append_event("vibe_reopened", Some(&project.id), json!({"chat": chat}))?;
    }
    Ok(())
}

/// 结束当前对话。没合并的改动留在分支 `vibe/<n>` 上，不进主分支。
pub async fn close(app: &mut AppData, project: &Project) -> Result<()> {
    let chat = current(&events_of(app, project)?).context("没有进行中的对话")?;
    app.append_event("vibe_closed", Some(&project.id), json!({"chat": chat}))?;
    crate::session::release_debug(app.root(), &project.path, &chat).await;
    // 这个对话是在修 bug 但一次都没合并：退回未修复（合并过的已是待验证，不动）
    crate::bugs::chat_finished(app, project, &chat, false).await
}

/// 下一句话会进哪个对话：有进行中的就是它，没有就是新开的那个编号（修 bug 时记下交给了哪个对话）。
pub(crate) fn next_chat(app: &AppData, project: &Project) -> Result<String> {
    let events = events_of(app, project)?;
    Ok(match current(&events) {
        Some(chat) => chat,
        None => format!("v{}", events.iter().filter_map(|e| e.data["chat"].as_str()).map(number).max().unwrap_or(0) + 1),
    })
}

/// 点 bug 的“修复”：bug 改为修复中，把 bug 交给开发（发进对话）。
pub async fn fix_bug<A: Approver>(app: &mut AppData, project: &Project, bug: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    // 对话发不出去时先别把 bug 标成修复中
    check_fix_bug(app, project, bug)?;
    let chat = next_chat(app, project)?;
    let message = crate::bugs::start_fix(app, project, bug, &chat).await?;
    send(app, project, &message, approver, observer).await
}

/// 用对话内容建一个需求走 spec 流程。对话里改过的代码不带过去：spec 要求测试先失败。
pub async fn convert(app: &mut AppData, project: &Project, name: &str) -> Result<Summary> {
    let events = events_of(app, project)?;
    let chat = current(&events).context("没有进行中的对话")?;
    let state = state_of(&events, &chat);
    let risk = state.is_some_and(|s| s["risk"] == true);
    // 每条压成一行，免得里面的标题打乱需求文件的分节
    let one_line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut goal = String::from("由对话转来。提出过的要求：\n\n");
    for e in events.iter().filter(|e| e.kind == "vibe_message" && e.data["chat"] == chat.as_str() && e.data["from"] == "人") {
        goal.push_str(&format!("- {}\n", one_line(e.data["text"].as_str().unwrap_or_default())));
    }
    if let Some(reason) = state.and_then(|s| s["reason"].as_str()).filter(|r| !r.is_empty()) {
        goal.push_str(&format!("\n转成需求的原因：{}\n", one_line(reason)));
    }
    let bugs = crate::bugs::fixing_bugs(app, project, &chat)?;
    if !bugs.is_empty() {
        goal.push_str("\n要修的 bug（docs/bug/，修好后再跑这几条用例的集成测试验证）：\n\n");
        for (id, name, case) in &bugs {
            goal.push_str(&format!("- {id} {name}（用例 {case}）\n"));
        }
    }
    goal.push_str(&format!("\n对话里改过的内容在分支 vibe/{}，只供参考，没有带入。", number(&chat)));
    let summary = flow::create_requirement(project, name, if risk { "高风险" } else { "M" }, &goal).await?;
    app.append_event("vibe_closed", Some(&project.id), json!({"chat": chat, "requirement": summary.id}))?;
    crate::session::release_debug(app.root(), &project.path, &chat).await;
    // 修 bug 的对话转成需求：bug 仍是修复中，由需求接着修，需求合并后改为待验证
    crate::bugs::chat_converted(app, project, &chat, &summary.id).await?;
    Ok(summary)
}

/// 分支上还没进主分支的改动（改名的新旧路径都算）。
async fn unmerged(work: &Work<'_>) -> Result<Vec<String>> {
    let text = git(&work.worktree, &["diff", "--name-only", "--no-renames", &format!("{}...HEAD", work.base)]).await?;
    Ok(text.lines().map(str::to_string).collect())
}

/// 改到高风险路径时返回原因。匹配方式和框架的 guard.py 相同（Python 的 fnmatch）。
async fn high_risk(project: &Project, changed: &[String]) -> Result<Option<String>> {
    let patterns = protected_patterns(project)?;
    if patterns.is_empty() {
        return Ok(None);
    }
    let script = "import fnmatch, json, sys\npaths, patterns = json.loads(sys.argv[1])\n\
                  print('\\n'.join(p for p in paths if any(fnmatch.fnmatch(p, q) for q in patterns)))";
    let out = tokio::process::Command::new("python3")
        .args(["-I", "-c", script, &json!([changed, patterns]).to_string()])
        .output()
        .await
        .context("无法运行 python3")?;
    if !out.status.success() {
        bail!("高风险路径匹配失败：{}", String::from_utf8_lossy(&out.stderr));
    }
    let hits: Vec<String> = String::from_utf8_lossy(&out.stdout).lines().map(str::to_string).collect();
    Ok((!hits.is_empty()).then(|| format!("改到了高风险路径：{}", hits.join("、"))))
}

async fn merge(app: &mut AppData, project: &Project, work: &Work<'_>, chat: &str) -> Result<()> {
    let files = unmerged(work).await?;
    let events = events_of(app, project)?;
    let title: String = events
        .iter()
        .rev()
        .find(|e| e.kind == "vibe_message" && e.data["chat"] == chat && e.data["from"] == "人")
        .and_then(|e| e.data["text"].as_str())
        .unwrap_or_default()
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(50)
        .collect();
    flow::merge(project, &work.branch, &format!("对话修改：{title}")).await?;
    app.append_event("vibe_merged", Some(&project.id), json!({"chat": chat, "files": files}))?;
    say(app, project, chat, "系统", &format!("检查通过，已合进主分支：{}", files.join("、")))?;
    // 这个对话是在修 bug：合并了就改为待验证
    crate::bugs::chat_finished(app, project, chat, true).await?;
    set_state(app, project, chat, OPEN, "", json!({}))
}
