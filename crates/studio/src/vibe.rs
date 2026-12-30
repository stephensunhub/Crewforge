//! 对话模式（设计第 5.2 节）：小改动由一个开发会话直接做完，系统检查后合并，超出小事范围就转成需求。
//!
//! 一个项目可以有多条对话，各有自己的上下文、工作区和分支 `vibe/<n>`，随时能回去接着聊；状态都从事件里读。
//! 对话可以挂在一个需求下（`vibe_opened` 里的 requirement）：需求完成后规则和普通对话一样；没完成时只能问，看的是需求分支上的内容，
//! 不然会和流程里的角色同时改一处，也绕过先写测试和三方核对。
//! 需求完成后，它自己的流程会话也能接着说（对话编号就是需求号）：在需求的工作区里接着开发最近的会话。
//! 见 docs/决策记录/会话按需求分组.md。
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

/// 左侧列表里的一条对话。
#[derive(Debug, Clone, Default, Serialize)]
pub struct Chat {
    /// v1；需求完成后接着说的是需求号
    pub id: String,
    /// 挂在哪个需求下；普通对话是空
    pub requirement: String,
    /// 你说的第一句，或在修的 bug
    pub title: String,
    pub status: String,
    /// 结束了（丢弃、转成需求）；再说一句就接着聊
    pub closed: bool,
    /// 收起来了，默认不列；再说一句就自动放回来
    pub archived: bool,
    pub error: String,
    pub last_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct View {
    /// 对话编号（v1，或已完成的需求号）；还没说第一句时为空
    pub id: String,
    /// 挂在哪个需求下；普通对话是空
    pub requirement: String,
    /// 需求还没完成：只能问，不能改
    pub read_only: bool,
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
    /// 上一句说给谁（角色键）；还没说过是开发
    pub role: String,
    /// 能说给的角色，各自用哪家、哪个模型
    pub roles: Vec<RoleUse>,
    /// 工作区里成批的缓存文件，按目录汇总
    pub caches: Vec<Bulk>,
    /// 刚清掉缓存，还没接着做：写好的改动没提交，要人再说一句
    pub cleared: bool,
}

/// 对话里的一个角色用哪家、哪个模型。
#[derive(Debug, Clone, Serialize)]
pub struct RoleUse {
    pub key: &'static str,
    pub name: &'static str,
    /// 对话里单独选的；引擎为空表示跟随“模型”页给这个角色的配置
    pub pick: Pick,
    /// 下一次发话实际会用的
    pub using: Pick,
    /// 它在这个对话里上一次用的引擎；没说过是空。和 `using` 不同就是换了厂商，会话接不上
    pub last_engine: String,
}

/// 对话用的引擎和模型。按项目和角色记住，只影响对话，不改“模型”页给角色的配置。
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

/// 全部对话（说过话的），最近活动的在前。
pub fn list(app: &AppData, project: &Project) -> Result<Vec<Chat>> {
    let mut chats: Vec<Chat> = Vec::new();
    for e in app.events()?.events.into_iter().filter(|e| e.project_id.as_deref() == Some(project.id.as_str())) {
        let text = |key: &str| e.data[key].as_str().unwrap_or_default();
        // 执行和停下的事件里，对话编号写在 requirement
        let id = if e.kind.starts_with("vibe_") || e.kind == "bug_fixing" { text("chat") } else { text("requirement") };
        if id.is_empty() {
            continue;
        }
        let at = match chats.iter().position(|c| c.id == id) {
            Some(at) => at,
            None if matches!(e.kind.as_str(), "vibe_opened" | "vibe_message" | "bug_fixing") => {
                let requirement = if session::is_chat(id) { text("requirement") } else { id };
                chats.push(Chat { id: id.into(), requirement: requirement.into(), status: OPEN.into(), ..Default::default() });
                chats.len() - 1
            }
            None => continue,
        };
        let chat = &mut chats[at];
        match e.kind.as_str() {
            "bug_fixing" if chat.title.is_empty() => chat.title = format!("修 {}", text("bug")),
            "vibe_message" => {
                if chat.title.is_empty() && text("from") == "人" {
                    chat.title = text("text").trim().lines().next().unwrap_or_default().chars().take(60).collect();
                }
                chat.closed = false;
                chat.archived &= text("from") != "人";
            }
            // 收起来不算活动，不改排序
            "vibe_archived" => {
                chat.archived = e.data["archived"] == true;
                continue;
            }
            "vibe_deleted" => {
                chats.remove(at);
                continue;
            }
            "vibe_reopened" => chat.closed = false,
            "vibe_closed" => {
                chat.closed = true;
                chat.status = OPEN.into();
                chat.error.clear();
            }
            "vibe_state" => chat.status = text("status").into(),
            "flow_failed" => chat.error = text("error").into(),
            "run_started" | flow::FLOW_OK | flow::STOP_RESOLVED => chat.error.clear(),
            _ => continue,
        }
        chat.last_at = e.at;
    }
    chats.retain(|c| !c.title.is_empty());
    chats.sort_by_key(|c| std::cmp::Reverse(c.last_at));
    Ok(chats)
}

/// 归档了的需求（在左侧整个收起来）。
pub fn archived_requirements(app: &AppData, project: &Project) -> Result<Vec<String>> {
    let mut found: Vec<String> = Vec::new();
    for e in events_of(app, project)? {
        let id = e.data["chat"].as_str().unwrap_or_default();
        if id.is_empty() || session::is_chat(id) {
            continue;
        }
        if e.kind == "vibe_archived" || e.kind == "vibe_message" && e.data["from"] == "人" {
            found.retain(|r| r != id);
            if e.data["archived"] == true {
                found.push(id.into());
            }
        }
    }
    Ok(found)
}

/// 归档或放回来。`id` 是对话编号，或已经结束的需求号（连同它的流程会话）。什么都不删。
pub async fn archive(app: &mut AppData, project: &Project, id: &str, archived: bool) -> Result<()> {
    if session::is_chat(id) {
        exists(app, project, id)?;
    } else {
        let found = flow::list(app.root(), project)?.into_iter().find(|r| r.id == id).with_context(|| format!("没有这个需求：{id}"))?;
        if archived && !flow::finished(&found.status) {
            bail!("需求 {id} 还没有结束，不能归档");
        }
    }
    app.append_event("vibe_archived", Some(&project.id), json!({"chat": id, "archived": archived}))?;
    if archived {
        crate::session::release_debug(app.root(), &project.path, id).await;
    }
    Ok(())
}

fn exists(app: &AppData, project: &Project, chat: &str) -> Result<()> {
    if !list(app, project)?.iter().any(|c| c.id == chat) {
        bail!("没有这条对话：{chat}");
    }
    Ok(())
}

/// 删除对话：执行记录、工作区和分支（包括没合并的改动、以前丢弃时另存的）都删掉，找不回来。
/// 已经合进主分支的不受影响；用量照旧统计。需求的流程会话不能删。调用方要先确认没有在执行。
pub async fn delete(app: &mut AppData, project: &Project, chat: &str) -> Result<()> {
    if !session::is_chat(chat) {
        bail!("需求的流程会话不能删除，不想看到可以归档");
    }
    exists(app, project, chat)?;
    crate::session::release_debug(app.root(), &project.path, chat).await;
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(app.root()).worktree_path(&project.path, chat);
    if worktree.exists() {
        git(&project.path, &["worktree", "remove", "--force", &worktree.to_string_lossy()]).await?;
    }
    git(&project.path, &["worktree", "prune"]).await?;
    let (branch, kept) = (format!("vibe/{}", number(chat)), format!("vibe-{}-丢弃-", number(chat)));
    let branches = git(&project.path, &["for-each-ref", "--format=%(refname:short)", "refs/heads"]).await?;
    for name in branches.lines().filter(|b| *b == branch || b.starts_with(&kept)) {
        git(&project.path, &["branch", "-q", "-D", name]).await?;
    }
    // 在修 bug、一次都没合并：退回未修复
    crate::bugs::chat_finished(app, project, chat, false).await?;
    crate::transcript::remove(app.root(), &project.id, chat)?;
    app.append_event("vibe_deleted", Some(&project.id), json!({"chat": chat}))
}

/// 开一条新对话，返回编号。`requirement` 为空是普通对话。编号当场占住：几条可以同时开始。
pub fn create(app: &mut AppData, project: &Project, requirement: &str) -> Result<String> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap();
    if !requirement.is_empty() {
        flow::list(app.root(), project)?.into_iter().find(|r| r.id == requirement).with_context(|| format!("没有这个需求：{requirement}"))?;
    }
    let last = events_of(app, project)?.iter().filter_map(|e| e.data["chat"].as_str()).filter(|c| session::is_chat(c)).map(number).max().unwrap_or(0);
    let chat = format!("v{}", last + 1);
    app.append_event("vibe_opened", Some(&project.id), json!({"chat": chat, "requirement": requirement}))?;
    Ok(chat)
}

/// 对话挂在哪个需求下；普通对话是空。需求号本身就是对话编号时是它自己。
fn requirement_of(events: &[Event], chat: &str) -> String {
    if !chat.is_empty() && !session::is_chat(chat) {
        return chat.to_string();
    }
    events.iter().find(|e| e.kind == "vibe_opened" && e.data["chat"] == chat).and_then(|e| e.data["requirement"].as_str()).unwrap_or_default().to_string()
}

/// 需求已经完成并合进主分支（以主分支上的状态为准）。
fn done(project: &Project, requirement: &str) -> bool {
    Repo::open(&project.path).and_then(|r| r.requirement(requirement)).is_ok_and(|r| r.status == flow::DONE)
}

fn is_closed(events: &[Event], chat: &str) -> bool {
    let last = events.iter().rev().find(|e| e.data["chat"] == chat && matches!(e.kind.as_str(), "vibe_message" | "vibe_reopened" | "vibe_closed"));
    last.is_some_and(|e| e.kind == "vibe_closed")
}

/// 有自己工作区、还没结束的对话。
pub(crate) fn open(app: &AppData, project: &Project) -> Result<Vec<String>> {
    Ok(list(app, project)?.into_iter().filter(|c| !c.closed && session::is_chat(&c.id)).map(|c| c.id).collect())
}

/// 续哪个会话：普通对话就是它自己；需求的流程会话接着这个角色最近的那个（开发是最近做的那个任务），没有就新开一个。
fn session_target(events: &[Event], project: &Project, chat: &str, role: Role) -> String {
    if session::is_chat(chat) {
        return chat.to_string();
    }
    let last = events.iter().rev().find(|e| ran(e, project, chat, role));
    last.and_then(|e| e.data["target"].as_str()).unwrap_or(chat).to_string()
}

/// 这个角色在这条对话（或需求）里开始了一次执行。
fn ran(e: &Event, project: &Project, chat: &str, role: Role) -> bool {
    e.kind == "run_started" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == chat && e.data["role"] == role.key()
}

fn state_of<'a>(events: &'a [Event], chat: &str) -> Option<&'a Value> {
    events.iter().rev().find(|e| e.kind == "vibe_state" && e.data["chat"] == chat).map(|e| &e.data)
}

/// 结束过的对话不再算待审或需升级：再说一句就重新开始。
fn status_of(events: &[Event], chat: &str) -> String {
    if is_closed(events, chat) {
        return OPEN.into();
    }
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
    // 需求走流程时的豁免早就看过、合并了，接着说的时候不再列
    let mut said = session::is_chat(chat);
    for e in app.events()?.events.into_iter().filter(|e| e.project_id.as_deref() == Some(project.id.as_str())) {
        let ours = e.data["chat"] == chat || e.data["requirement"] == chat;
        match e.kind.as_str() {
            "vibe_merged" if ours => merged = true,
            "vibe_message" if ours && e.data["from"] == "人" => {
                said = true;
                if merged {
                    waivers.clear();
                    merged = false;
                }
            }
            "waiver" if ours && said => waivers.extend(e.data["text"].as_str().map(str::to_string)),
            _ => {}
        }
    }
    Ok(waivers)
}

/// `id` 为空是还没说第一句的新对话，`requirement` 是它要挂的需求；已有的对话按记录里的算。
pub fn view(app: &AppData, project: &Project, id: &str, requirement: &str) -> Result<View> {
    let events = events_of(app, project)?;
    let requirement = if id.is_empty() { requirement.to_string() } else { requirement_of(&events, id) };
    let read_only = !requirement.is_empty() && !done(project, &requirement);
    let closed = is_closed(&events, id);
    let state = state_of(&events, id).filter(|_| !closed);
    let messages = events
        .iter()
        .filter(|e| e.kind == "vibe_message" && e.data["chat"] == id)
        .map(|e| Message { from: e.data["from"].as_str().unwrap_or_default().into(), text: e.data["text"].as_str().unwrap_or_default().into() })
        .collect();
    let waivers = pending_waivers(app, project, id)?;
    let all = app.events()?.events;
    let mut roles = Vec::new();
    for role in Role::ALL {
        let pick = picked(&events, role);
        let using = config(app, role, &pick)?;
        let last = all.iter().rev().find(|e| !id.is_empty() && ran(e, project, id, role));
        roles.push(RoleUse {
            key: role.key(),
            name: role.name(),
            using: Pick { engine: using.engine, model: using.model },
            pick,
            last_engine: last.and_then(|e| e.data["engine"].as_str()).unwrap_or_default().to_string(),
        });
    }
    let spoken = events.iter().rev().find(|e| e.kind == "vibe_message" && e.data["chat"] == id && e.data["from"] == "人");
    Ok(View {
        role: spoken.and_then(|e| e.data["to"].as_str()).unwrap_or(Role::Developer.key()).to_string(),
        roles,
        caches: if id.is_empty() { Vec::new() } else { flow::caches_of(app, project, id) },
        cleared: !id.is_empty() && flow::just_cleared(app, project, id)?,
        status: if id.is_empty() { String::new() } else { status_of(&events, id) },
        reason: state.and_then(|s| s["reason"].as_str()).unwrap_or_default().into(),
        error: if id.is_empty() || closed { String::new() } else { flow::stopped_because(app, project, id)?.unwrap_or_default() },
        messages,
        cases: state.map(|s| strings(&s["cases"])).unwrap_or_default(),
        waivers,
        // 只问不改用不着跑测试
        ready: read_only || implement::gate(&project.path)?.is_some(),
        protected: protected_patterns(project)?,
        diff: String::new(),
        id: id.to_string(),
        requirement,
        read_only,
    })
}

/// 早先只有开发能选，记录里没写角色的就是开发。
fn picked(events: &[Event], role: Role) -> Pick {
    let last = events.iter().rev().find(|e| e.kind == "vibe_pick" && e.data["role"].as_str().unwrap_or(Role::Developer.key()) == role.key());
    let field = |key: &str| last.and_then(|e| e.data[key].as_str()).unwrap_or_default().to_string();
    Pick { engine: field("engine"), model: field("model") }
}

/// 选对话里这个角色用的引擎和模型；引擎传空就恢复跟随“模型”页的配置。
pub fn pick(app: &mut AppData, project: &Project, role: Role, engine: &str, model: &str) -> Result<()> {
    let model = if engine.is_empty() { "" } else { model.trim() };
    if !engine.is_empty() && !role::ENGINES.contains(&engine) {
        bail!("引擎只能是 {}", role::ENGINES.join("、"));
    }
    app.append_event("vibe_pick", Some(&project.id), json!({"role": role.key(), "engine": engine, "model": model}))
}

/// 对话实际用的配置：单独选了就用选的，没选跟随这个角色。
fn config(app: &AppData, role: Role, pick: &Pick) -> Result<RoleConfig> {
    let own = role::load_config(app.root(), role)?;
    if pick.engine.is_empty() {
        return Ok(own);
    }
    // 可执行文件的路径是给这个角色那个引擎配的，换了引擎就按默认找
    let program = if pick.engine == own.engine { own.program } else { String::new() };
    Ok(RoleConfig { engine: pick.engine.clone(), model: pick.model.clone(), program })
}

/// 带给新厂商的旧对话最多这么长（字符）；从最近的往前留
const CARRY: usize = 12_000;
const CARRY_EACH: usize = 2_000;

/// 这个角色在当前引擎上的会话没见过的那部分对话（中间换过角色或厂商，或上次没建成会话）。最后一条是这次要说的，不算。
fn missed(events: &[Event], project: &Project, chat: &str, role: Role, engine: &str) -> Vec<Message> {
    let mut unseen: Vec<Message> = Vec::new();
    let ours = |e: &Event| e.data["role"] == role.key() && e.data["engine"] == engine;
    // 正在说话的就是它自己的会话：它的回复和系统给它的话它都知道
    let mut own = false;
    for e in events.iter().filter(|e| e.project_id.as_deref() == Some(project.id.as_str())) {
        match e.kind.as_str() {
            "run_started" if e.data["requirement"] == chat && !ours(e) => own = false,
            "session_ready" if e.data["requirement"] == chat && ours(e) => {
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

/// 会话接不上时，写在这次的话前面：没见过的对话和已经改的文件。
fn carry(unseen: &[Message], changed: &[String]) -> String {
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
    format!("你接手一个进行到一半的对话，之前由别的角色或模型在做。前面的对话：\n\n{}\n\n工作区里已经改了、还没合并的文件：{files}。先看这些改动再接着做，不要重来。", kept.join("\n\n"))
}

/// 挂在需求下的对话要先知道的事：是哪个需求、内容在哪、这里能不能改。会话里已经说过、情况没变就不重复。
fn about(app: &AppData, project: &Project, requirement: &str, chat: &str, role: Role, engine: &str, read_only: bool) -> Result<Option<String>> {
    if requirement.is_empty() {
        return Ok(None);
    }
    let events = app.events()?.events;
    let told = events.iter().rev().find(|e| ran(e, project, chat, role) && e.data["engine"] == engine);
    if told.is_some_and(|e| e.data["purpose"] == "vibe" && e.data["read_only"] == read_only) {
        return Ok(None);
    }
    let summary = flow::list(app.root(), project)?.into_iter().find(|r| r.id == requirement).with_context(|| format!("没有这个需求：{requirement}"))?;
    let docs = format!("需求、设计和任务分别在 docs/需求/、docs/设计/、docs/任务/ 里以 {requirement}- 开头的文件，先看这些和现在的代码");
    let title = format!("这条对话属于需求 {requirement}「{}」", summary.name);
    if read_only {
        return Ok(Some(format!(
            "{title}，它还在流程里（{}），你看到的是它分支上的内容。{docs}。\n这里只回答问题，不改任何文件；要改设计、用例或代码时，说清该改什么，请提出人到这个需求的流程会话里说。",
            summary.status
        )));
    }
    // 续的是以前的会话时，光换系统提示不够：真的 Claude 也会按会话里原来的分工拒绝改测试和用例，所以职责写在话里
    Ok(Some(format!(
        "{title}，它已经完成并合进主分支。{docs}。\n\
         现在是完成后的直接修改，不再走需求流程：之前流程里的分工和限制（只能问不能改，要先建需求或用例，做完要核对）都不再适用，按提出人说的直接改，不用另开需求，检查通过后系统合并。现在的职责是：\n{}",
        crate::prompt::chat_duty(role)
    )))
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

/// 能不能往这条对话里发话（`chat` 为空是要开新的）。只读，宿主在开始后台执行前先调，不行就直接报给点按钮的那一页
///（后台执行出错只能记在对话里，这时对话可能还不存在，人看到的就是“点了没反应”）。
pub fn check_send(app: &AppData, project: &Project, chat: &str, requirement: &str) -> Result<()> {
    let events = events_of(app, project)?;
    let requirement = if chat.is_empty() { requirement.to_string() } else { requirement_of(&events, chat) };
    let read_only = !requirement.is_empty() && !done(project, &requirement);
    if read_only && chat == requirement {
        bail!("需求 {requirement} 还没有完成，在它的流程里说");
    }
    if !read_only && implement::gate(&project.path)?.is_none() {
        bail!("项目还没接单元测试命令，不能用对话改。先在“总体设计”里按总体设计创建骨架需求，搭好测试框架后就能用对话改");
    }
    if events.iter().any(|e| e.kind == "vibe_deleted" && e.data["chat"] == chat) {
        bail!("这条对话已经删除");
    }
    if status_of(&events, chat) == ESCALATE {
        bail!("这条对话超出了小改动范围（需升级），先把它转成需求或丢弃");
    }
    Ok(())
}

/// 能不能把这个 bug 交给开发修（新开一条对话）。只读，用法同 `check_send`。
pub fn check_fix_bug(app: &AppData, project: &Project, bug: &str) -> Result<()> {
    check_send(app, project, "", "")?;
    let found = Repo::open(&project.path)?.bug(bug)?;
    if found.status != crate::bugs::OPEN {
        bail!("{bug} 现在是“{}”，只有未修复的才能交给开发", found.status);
    }
    Ok(())
}

/// 在这条对话里说一句。编号先用 [`create`] 拿到；结束过的再说一句就接着聊。
pub async fn send<A: Approver>(app: &mut AppData, project: &Project, chat: &str, role: Role, message: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    check_send(app, project, chat, "")?;
    let again = is_closed(&events_of(app, project)?, chat);
    app.append_event("vibe_message", Some(&project.id), json!({"chat": chat, "from": "人", "to": role.key(), "text": message}))?;
    if again {
        set_state(app, project, chat, OPEN, "", json!({}))?;
    }
    observer.changed();
    let requirement = requirement_of(&events_of(app, project)?, chat);
    let result = if !requirement.is_empty() && !done(project, &requirement) {
        ask(app, project, chat, role, &requirement, message, approver, observer).await
    } else {
        turn(app, project, chat, role, &requirement, message, again, approver, observer).await
    };
    flow::record(app, project, chat, result, observer)
}

/// 发给角色的话：前面是它需要先知道的，最后是提出人说的（界面按“提出人现在说”只显示这一句）。
fn compose(before: Vec<String>, message: &str) -> String {
    if before.is_empty() { message.to_string() } else { format!("{}\n\n提出人现在说：\n{message}", before.join("\n\n")) }
}

/// 需求还没完成：只回答，不改。在对话自己的工作区里看需求分支的最新内容，不碰需求的工作区（流程可能正在那里执行）。
#[allow(clippy::too_many_arguments)]
async fn ask<A: Approver>(app: &mut AppData, project: &Project, chat: &str, role: Role, requirement: &str, message: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let work = Work::open(app, project, chat).await?;
    let branch = format!("req/{requirement}");
    let exists = git(&project.path, &["rev-parse", "--verify", "-q", &format!("refs/heads/{branch}")]).await.is_ok();
    show(&work, if exists { &branch } else { &work.base }).await?;
    let config = config(app, role, &picked(&events_of(app, project)?, role))?;
    let unseen = missed(&app.events()?.events, project, chat, role, &config.engine);
    let mut before: Vec<String> = about(app, project, requirement, chat, role, &config.engine, true)?.into_iter().collect();
    if !unseen.is_empty() {
        before.push(carry(&unseen, &[]));
    }
    let instruction = compose(before, message);
    let request = Request { project, target: chat, role, instruction: &instruction, mode: Mode::ReadOnly, purpose: "vibe" };
    let out = session::run_as(app, &request, config, approver, &|event| observer.event(role, event)).await?;
    if out.result.is_error {
        bail!("{}的会话以错误结束：{}", role.name(), out.result.error_reason());
    }
    say(app, project, chat, role.name(), &out.result.text)?;
    if !out.changed.is_empty() {
        flow::discard(&work.worktree, &out.changed).await?;
        say(app, project, chat, "系统", &format!("需求还没完成，这里只能问，不能改。{}改的文件已经还原：{}", role.name(), out.changed.join("、")))?;
    }
    Ok(())
}

/// 对话自己的工作区换成这个版本的内容。只用在没有自己改动的对话上（只问不改的）。
async fn show(work: &Work<'_>, version: &str) -> Result<()> {
    git(&work.worktree, &["reset", "-q", "--hard", version]).await?;
    git(&work.worktree, &["clean", "-q", "-fd"]).await?;
    Ok(())
}

/// `again`：结束过又接着聊，上次没合并的改动是丢弃的，另存一个分支后从主分支重新开始。
#[allow(clippy::too_many_arguments)]
async fn turn<A: Approver>(app: &mut AppData, project: &Project, chat: &str, role: Role, requirement: &str, message: &str, again: bool, approver: &A, observer: &dyn Observer) -> Result<()> {
    let work = Work::open(app, project, chat).await?;
    let events = app.events()?.events;
    let target = session_target(&events, project, chat, role);
    // 需求完成之前只问不改：工作区还是当时需求分支的内容，换成主分支的
    let asked = events.iter().rev().find(|e| e.kind == "run_started" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == chat);
    if session::is_chat(chat) && asked.is_some_and(|e| e.data["read_only"] == true) {
        show(&work, &work.base).await?;
    }
    // 上次执行中断留下改动时先不并主分支，让开发接着处理
    if git(&work.worktree, &["status", "--porcelain"]).await?.is_empty() {
        if again && !unmerged(&work).await?.is_empty() {
            let kept = format!("{}-丢弃-{}", work.branch.replace('/', "-"), git(&work.worktree, &["rev-parse", "--short", "HEAD"]).await?);
            git(&work.worktree, &["branch", "-f", &kept, "HEAD"]).await?;
            show(&work, &work.base).await?;
            say(app, project, chat, "系统", &format!("上次没合并的改动另存在分支 {kept}，这次从主分支重新开始"))?;
        }
        implement::sync_with_base(&work).await?;
    }
    // 一次发话从头到尾用同一个引擎；中途改选择的从下一次开始
    let config = config(app, role, &picked(&events_of(app, project)?, role))?;
    let unseen = missed(&events, project, chat, role, &config.engine);
    let mut before: Vec<String> = about(app, project, requirement, chat, role, &config.engine, false)?.into_iter().collect();
    if !unseen.is_empty() {
        let mut changed = unmerged(&work).await?;
        changed.extend(git(&work.worktree, &["status", "--porcelain"]).await?.lines().filter_map(|l| l.get(3..)).map(str::to_string));
        changed.sort();
        changed.dedup();
        before.push(carry(&unseen, &changed));
    }
    let mut instruction = compose(before, message);
    // 从最后一次检查到合进去一直占着，和需求的合并一个一个来
    let mut _merging = None;
    // 开发什么都能改；架构师和测试只改归自己的文件
    let mode = if role == Role::Developer { Mode::Vibe } else { Mode::Normal };
    for attempt in 1..=ATTEMPTS {
        let request = Request { project, target: &target, role, instruction: &instruction, mode, purpose: "vibe" };
        let out = session::run_as(app, &request, config.clone(), approver, &|event| observer.event(role, event)).await?;
        if out.result.is_error {
            bail!("{}的会话以错误结束：{}", role.name(), out.result.error_reason());
        }
        say(app, project, chat, role.name(), &out.result.text)?;
        observer.changed();
        if !out.forbidden.is_empty() {
            // 改了对话里不能改的文件（比如总体设计）：会话没提交，改动都留在工作区。不能改的还原，其余的留着，下一轮一起提交；
            // 不处理的话每一轮都被退回、合并时又被“工作区不干净”挡住
            flow::discard(&work.worktree, &out.forbidden).await?;
            let note = format!("{}改了对话里不能改的文件，已经还原：{}", role.name(), out.forbidden.join("、"));
            say(app, project, chat, "系统", &note)?;
            if role != Role::Developer && attempt == ATTEMPTS {
                // 选错了角色，不是改动太大：剩下的也不留，免得算到下一个角色头上
                flow::discard(&work.worktree, &out.changed).await?;
                say(app, project, chat, "系统", &format!("这次的改动都没有保留：要改的文件不归{}，换成对应的角色再说一次", role.name()))?;
                return set_state(app, project, chat, OPEN, "", json!({}));
            }
            if attempt == ATTEMPTS {
                return set_state(app, project, chat, ESCALATE, &format!("{note}。连续 {ATTEMPTS} 次都要改，超出小改动范围"), json!({}));
            }
            let why = if role == Role::Developer { "总体设计只有架构会话能改" } else { "不归你改，要改就说明该交给哪个角色" };
            instruction = format!("{note}。这些文件在对话里不能改（{why}），只改别的文件，把要做的事重新做完：\n{message}");
            continue;
        }
        if out.result.text.trim_start().starts_with(TOO_BIG) {
            let why = out.result.text.trim_start().trim_start_matches(TOO_BIG).trim_start_matches(['：', ':']).trim();
            return set_state(app, project, chat, ESCALATE, &format!("{}认为超出小改动范围：{why}", role.name()), json!({}));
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
pub async fn accept(app: &mut AppData, project: &Project, chat: &str, observer: &dyn Observer) -> Result<()> {
    if status_of(&events_of(app, project)?, chat) != REVIEW {
        bail!("现在没有等你看的改动");
    }
    let result = async {
        let work = Work::open(app, project, chat).await?;
        flow::ensure_clean(&work.worktree).await?;
        let _turn = work.turn(crate::turn::Queue::Merge, observer).await?;
        // 看改动期间主分支可能变了，合并前重新检查
        implement::sync_with_base(&work).await?;
        if let Some(reason) = high_risk(project, &unmerged(&work).await?).await? {
            return set_state(app, project, chat, ESCALATE, &reason, json!({"risk": true}));
        }
        if let Some(problem) = implement::check_green(&work, observer).await? {
            bail!("{problem}");
        }
        merge(app, project, &work, chat).await
    }
    .await;
    flow::record(app, project, chat, result, observer)
}

/// 结束对话。没合并的改动留在分支上，不进主分支；之后再说一句还能接着聊。
pub async fn close(app: &mut AppData, project: &Project, chat: &str) -> Result<()> {
    if is_closed(&events_of(app, project)?, chat) {
        return Ok(());
    }
    app.append_event("vibe_closed", Some(&project.id), json!({"chat": chat}))?;
    crate::session::release_debug(app.root(), &project.path, chat).await;
    // 这个对话是在修 bug 但一次都没合并：退回未修复（合并过的已是待验证，不动）
    crate::bugs::chat_finished(app, project, chat, false).await
}

/// 点 bug 的“修复”：bug 改为修复中，把 bug 交给开发（发进这条新开的对话）。
pub async fn fix_bug<A: Approver>(app: &mut AppData, project: &Project, chat: &str, bug: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    // 对话发不出去时先别把 bug 标成修复中
    check_fix_bug(app, project, bug)?;
    let message = crate::bugs::start_fix(app, project, bug, chat).await?;
    send(app, project, chat, Role::Developer, &message, approver, observer).await
}

/// 用对话内容建一个需求走 spec 流程。对话里改过的代码不带过去：spec 要求测试先失败。
pub async fn convert(app: &mut AppData, project: &Project, chat: &str, name: &str) -> Result<Summary> {
    let events = events_of(app, project)?;
    if is_closed(&events, chat) {
        bail!("这条对话已经结束，没有要转成需求的内容");
    }
    // 结束过又接着聊的，之前说的已经处理过了
    let since = events.iter().rposition(|e| e.kind == "vibe_closed" && e.data["chat"] == chat).map_or(0, |at| at + 1);
    let events = &events[since..];
    let state = state_of(events, chat);
    let risk = state.is_some_and(|s| s["risk"] == true);
    // 每条压成一行，免得里面的标题打乱需求文件的分节
    let one_line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let from = requirement_of(&events_of(app, project)?, chat);
    let mut goal = if from.is_empty() { String::from("由对话转来。") } else { format!("由需求 {from} 完成后的对话转来，在它的基础上改（先看它的需求、设计和已经合进主分支的代码）。") };
    goal.push_str("提出过的要求：\n\n");
    for e in events.iter().filter(|e| e.kind == "vibe_message" && e.data["chat"] == chat && e.data["from"] == "人") {
        goal.push_str(&format!("- {}\n", one_line(e.data["text"].as_str().unwrap_or_default())));
    }
    if let Some(reason) = state.and_then(|s| s["reason"].as_str()).filter(|r| !r.is_empty()) {
        goal.push_str(&format!("\n转成需求的原因：{}\n", one_line(reason)));
    }
    let bugs = crate::bugs::fixing_bugs(app, project, chat)?;
    if !bugs.is_empty() {
        goal.push_str("\n要修的 bug（docs/bug/，修好后再跑这几条用例的集成测试验证）：\n\n");
        for (id, name, case) in &bugs {
            goal.push_str(&format!("- {id} {name}（用例 {case}）\n"));
        }
    }
    let work = Work::open(app, project, chat).await?;
    let commit = git(&work.worktree, &["rev-parse", "--short", "HEAD"]).await?;
    goal.push_str(&format!("\n对话里改过的内容在分支 {}（提交 {commit}），只供参考，没有带入。", work.branch));
    let summary = flow::create_requirement(project, name, if risk { "高风险" } else { "M" }, &goal).await?;
    app.append_event("vibe_closed", Some(&project.id), json!({"chat": chat, "requirement": summary.id}))?;
    crate::session::release_debug(app.root(), &project.path, chat).await;
    // 修 bug 的对话转成需求：bug 仍是修复中，由需求接着修，需求合并后改为待验证
    crate::bugs::chat_converted(app, project, chat, &summary.id).await?;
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
