//! bug 管理（见 docs/决策记录/集成测试只由AI驱动.md）：`docs/bug/B编号-名称.md`，文件头“用例”“状态”，正文是现象和记录。
//! 状态只由系统改：未修复 → 修复中（点“修复”交给开发）→ 待验证（对话里的修改合并了）→ 已关闭（集成测试通过，或人关掉）。
//! 集成测试判断失败的用例提 bug；同一条用例已有没关闭的 bug 时不重复建，只补一条记录。都写在主分支上并提交。

use crate::flow::commit_file;
use anyhow::{Context, Result, bail};
use crewforge_store::app::{AppData, Event, Project};
use crewforge_store::repo::Repo;
use serde::Serialize;
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;

pub const OPEN: &str = "未修复";
pub const FIXING: &str = "修复中";
pub const VERIFY: &str = "待验证";
pub const CLOSED: &str = "已关闭";

/// 记“点了修复、交给哪个对话”的事件
const FIXING_EVENT: &str = "bug_fixing";

/// bug 文件头“用例”里有没有这条用例（可能写成链接或带标题）。
pub fn mentions_case(header: &str, case: &str) -> bool {
    header.split(|ch: char| !(ch.is_alphanumeric() || ch == '-')).any(|w| w == case)
}

#[derive(Debug, Clone, Serialize)]
pub struct BugItem {
    pub id: String,
    pub name: String,
    /// 挂的用例编号
    pub case: String,
    /// 在哪个环境发现的；本机是空
    pub env: String,
    pub status: String,
    /// 仓库内相对路径
    pub path: String,
    /// 标题和文件头之后的正文（现象、记录）
    pub body: String,
    /// 修复中的：交给了谁、修到哪了
    pub fix: Option<Fix>,
}

/// 修到哪了。状态仍是“修复中”，这里说明实际有没有人在修，不然开发早就停了页面还像在修。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Fix {
    /// 哪个对话
    pub chat: String,
    /// 对话转成了需求时，由哪个需求接着修；没转是空
    pub requirement: String,
    /// working 开发正在改 | changed 改了代码还没合并 | unchanged 看过、没有改代码 | stopped 停下了 | requirement 由需求在修
    pub state: String,
    /// 开发最后说的，或停下的原因
    pub answer: String,
}

/// 主分支上的全部 bug，没关闭的在前。
pub fn view(project: &Project) -> Result<Vec<BugItem>> {
    let repo = Repo::open(&project.path)?;
    let mut items: Vec<BugItem> = repo
        .bugs()?
        .into_iter()
        .map(|b| {
            let text = std::fs::read_to_string(&b.path).unwrap_or_default();
            let body = text.lines().skip_while(|l| !l.trim().is_empty()).collect::<Vec<_>>().join("\n").trim().to_string();
            BugItem { path: b.path.strip_prefix(&project.path).unwrap_or(&b.path).to_string_lossy().into_owned(), id: b.id, name: b.name, case: b.case, env: b.env, status: b.status, body, fix: None }
        })
        .collect();
    items.sort_by_key(|b| (b.status == CLOSED, std::cmp::Reverse(b.id.clone())));
    Ok(items)
}

/// 同 [`view`]，修复中的带上修到哪了。`running`：正在执行的对话。
pub fn view_in(app: &AppData, project: &Project, running: &[String]) -> Result<Vec<BugItem>> {
    let events: Vec<_> = app.events()?.events.into_iter().filter(|e| e.project_id.as_deref() == Some(project.id.as_str())).collect();
    let mut items = view(project)?;
    for b in items.iter_mut().filter(|b| b.status == FIXING) {
        b.fix = progress(&events, &b.id, running);
    }
    Ok(items)
}

fn progress(events: &[Event], bug: &str, running: &[String]) -> Option<Fix> {
    let start = events.iter().rposition(|e| e.kind == FIXING_EVENT && e.data["bug"] == bug)?;
    let chat = events[start].data["chat"].as_str()?.to_string();
    // 同一个对话后来又接了别的 bug：之后说的就不是这一个了
    let next = events[start + 1..].iter().position(|e| e.kind == FIXING_EVENT && e.data["chat"] == chat.as_str()).map(|n| start + 1 + n);
    let since = &events[start + 1..next.unwrap_or(events.len())];
    let text = |e: &Event, k: &str| e.data[k].as_str().unwrap_or_default().to_string();
    if let Some(requirement) = events[start..].iter().filter(|e| e.kind == "vibe_closed" && e.data["chat"] == chat.as_str()).map(|e| text(e, "requirement")).find(|r| !r.is_empty()) {
        return Some(Fix { chat, requirement, state: "requirement".into(), answer: String::new() });
    }
    let runs: Vec<&Event> = since.iter().filter(|e| matches!(e.kind.as_str(), "run_finished" | "run_failed") && e.data["target"] == chat.as_str()).collect();
    let failed = runs.last().filter(|e| e.kind == "run_failed" || e.data["is_error"] == true);
    let changed = runs.iter().any(|e| e.data["changed"].as_array().is_some_and(|c| !c.is_empty()));
    let state = if running.contains(&chat) && next.is_none() {
        "working"
    } else if failed.is_some() || runs.is_empty() {
        // 一轮都没跑完：应用中途退出，或还没开始就出错了
        "stopped"
    } else if changed {
        "changed"
    } else {
        "unchanged"
    };
    let said = since.iter().rev().find(|e| e.kind == "vibe_message" && e.data["chat"] == chat.as_str() && e.data["from"] == "开发").map(|e| text(e, "text"));
    // 改了却没合并的，系统记了为什么停在这（检查没过、要你看）
    let why = since.iter().rev().find(|e| e.kind == "vibe_state" && e.data["chat"] == chat.as_str()).map(|e| text(e, "reason")).filter(|r| !r.is_empty() && state == "changed");
    let said = why.or(said);
    let answer = failed.map(|e| text(e, "error")).filter(|e| !e.is_empty()).or(said).unwrap_or_default();
    Some(Fix { chat, requirement: String::new(), state: state.into(), answer })
}

/// 人把修复中的退回未修复：开发没修成或不认同它的结论，之后可以再交一次。
pub async fn reopen(project: &Project, id: &str) -> Result<()> {
    let repo = Repo::open(&project.path)?;
    let bug = repo.bug(id)?;
    if bug.status != FIXING {
        bail!("{id} 现在是“{}”，只有修复中的才能退回", bug.status);
    }
    repo.set_bug_status(id, OPEN)?;
    append_record(&bug.path, &format!("{} 人工退回未修复", now().await))?;
    commit_file(&project.path, &bug.path, &format!("{id} 退回未修复")).await
}

async fn now() -> String {
    let out = tokio::process::Command::new("date").arg("+%F %H:%M").output().await;
    out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

/// 在 bug 末尾的“记录”一节补一行。
fn append_record(path: &Path, line: &str) -> Result<()> {
    let mut text = std::fs::read_to_string(path)?;
    if !text.contains("\n## 记录") {
        text = format!("{}\n\n## 记录\n", text.trim_end());
    }
    text = format!("{}\n- {line}\n", text.trim_end());
    std::fs::write(path, text)?;
    Ok(())
}

fn file_name_part(title: &str) -> String {
    let name: String = title.chars().filter(|c| !"/\\:*?\"<>|`#".contains(*c)).map(|c| if c.is_whitespace() { '-' } else { c }).take(30).collect();
    if name.is_empty() { "缺陷".into() } else { name }
}

/// 一条用例的 AI 集成测试结果。
pub struct Finding<'a> {
    pub case: &'a str,
    pub title: &'a str,
    /// 通过 | 失败 | 判断不了
    pub result: &'a str,
    pub note: &'a str,
}

/// 按 AI 集成测试的结果提 bug、关 bug（主分支，逐个提交）：失败的提 bug 或在已有的没关闭的 bug 上补记录（待验证的退回未修复）；
/// 通过的把这条用例没关闭的 bug 关掉；判断不了的不动。返回新建或改动了的 bug 编号。
pub async fn record_findings(project: &Project, env: &str, findings: &[Finding<'_>], evidence: &str) -> Result<Vec<String>> {
    let repo = Repo::open(&project.path)?;
    let when = now().await;
    let mut touched = Vec::new();
    for f in findings {
        let open: Vec<_> = repo.bugs()?.into_iter().filter(|b| b.status != CLOSED && b.env == env && mentions_case(&b.case, f.case)).collect();
        match f.result {
            crate::ai_test::FAILED => {
                if let Some(bug) = open.first() {
                    if bug.status == VERIFY {
                        repo.set_bug_status(&bug.id, OPEN)?;
                    }
                    append_record(&bug.path, &format!("{when} 集成测试（AI）：仍然失败：{}", f.note))?;
                    commit_file(&project.path, &bug.path, &format!("{} 集成测试仍然失败", bug.id)).await?;
                    touched.push(bug.id.clone());
                } else {
                    let number = repo.bugs()?.iter().filter_map(|b| b.id.trim_start_matches('B').parse::<u32>().ok()).max().unwrap_or(0) + 1;
                    let id = format!("B{number:03}");
                    let path = project.path.join("docs/bug").join(format!("{id}-{}.md", file_name_part(f.title)));
                    std::fs::create_dir_all(path.parent().context("bug 路径无效")?)?;
                    let text = format!(
                        "# {id} {title}\n用例：{case}\n状态：{OPEN}\n{at}\n## 现象\n\n{note}\n\n## 记录\n\n- {when} 集成测试（AI）发现：{note}（截图和日志：{evidence}）\n",
                        title = f.title,
                        case = f.case,
                        at = if env.is_empty() { String::new() } else { format!("环境：{env}\n") },
                        note = f.note
                    );
                    std::fs::write(&path, text)?;
                    commit_file(&project.path, &path, &format!("{id} 集成测试发现：{} 不符合用例", f.case)).await?;
                    touched.push(id);
                }
            }
            crate::ai_test::PASSED => {
                for bug in open {
                    repo.set_bug_status(&bug.id, CLOSED)?;
                    append_record(&bug.path, &format!("{when} 集成测试（AI）通过，关闭"))?;
                    commit_file(&project.path, &bug.path, &format!("{} 集成测试通过，关闭", bug.id)).await?;
                    touched.push(bug.id);
                }
            }
            _ => {}
        }
    }
    Ok(touched)
}

/// 点“修复”：bug 改为修复中，记下交给哪个对话，返回发给开发的话（带用例原文和现象）。
pub async fn start_fix(app: &mut AppData, project: &Project, id: &str, chat: &str) -> Result<String> {
    let repo = Repo::open(&project.path)?;
    let bug = repo.bug(id)?;
    if bug.status != OPEN {
        bail!("{id} 现在是“{}”，只有未修复的才能交给开发", bug.status);
    }
    let case = repo.cases()?.into_iter().find(|c| mentions_case(&bug.case, &c.id));
    let text = std::fs::read_to_string(&bug.path)?;
    repo.set_bug_status(id, FIXING)?;
    append_record(&bug.path, &format!("{} 交给开发修复（对话 {chat}）", now().await))?;
    commit_file(&project.path, &bug.path, &format!("{id} 交给开发修复")).await?;
    app.append_event(FIXING_EVENT, Some(&project.id), json!({"bug": id, "chat": chat}))?;
    let rule = case.map(|c| format!("用例 {} {}：\n{}\n\n", c.id, c.title, c.body.trim())).unwrap_or_default();
    Ok(format!(
        "修复 {id} {}。这是集成测试（AI 像用户一样操作产品）发现的、和用例不一致的地方。\n\n{rule}bug 原文：\n{}\n\n按用例把实现改对；不改用例、测试和 docs/bug/ 下的文件（bug 的状态由系统改）。改完说明改了什么、怎么确认的。",
        bug.name,
        text.trim()
    ))
}

/// 人关掉一个 bug（比如 AI 误报）。
pub async fn close(project: &Project, id: &str) -> Result<()> {
    let repo = Repo::open(&project.path)?;
    let bug = repo.bug(id)?;
    if bug.status == CLOSED {
        return Ok(());
    }
    repo.set_bug_status(id, CLOSED)?;
    append_record(&bug.path, &format!("{} 人工关闭", now().await))?;
    commit_file(&project.path, &bug.path, &format!("{id} 人工关闭")).await
}

/// 交给这个对话修的 bug 编号。
fn fixing_in(app: &AppData, project: &Project, chat: &str) -> Result<Vec<String>> {
    let mut ids: Vec<String> = app
        .events()?
        .events
        .into_iter()
        .filter(|e| e.kind == FIXING_EVENT && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["chat"] == chat)
        .filter_map(|e| e.data["bug"].as_str().map(str::to_string))
        .collect();
    ids.dedup();
    Ok(ids)
}

/// 交给这个对话、还在修复中的 bug（编号和名称），转需求时写进需求。
pub(crate) fn fixing_bugs(app: &AppData, project: &Project, chat: &str) -> Result<Vec<(String, String, String)>> {
    let repo = Repo::open(&project.path)?;
    Ok(fixing_in(app, project, chat)?
        .into_iter()
        .filter_map(|id| repo.bug(&id).ok())
        .filter(|b| b.status == FIXING)
        .map(|b| (b.id, b.name, b.case))
        .collect())
}

/// 修它的对话转成了需求：状态仍是修复中，记下由哪个需求接着修；需求结束后由 `settle` 改状态。
pub(crate) async fn chat_converted(app: &AppData, project: &Project, chat: &str, requirement: &str) -> Result<()> {
    let repo = Repo::open(&project.path)?;
    for (id, _, _) in fixing_bugs(app, project, chat)? {
        let bug = repo.bug(&id)?;
        append_record(&bug.path, &format!("{} 对话转成需求 {requirement}，由需求接着修", now().await))?;
        commit_file(&project.path, &bug.path, &format!("{id} 转由需求 {requirement} 修复")).await?;
    }
    Ok(())
}

/// 一个需求最后怎么样了（以主分支为准）：拆分的按拆出的需求算，有一个还没结束就算没结束，有一个完成就算完成，都撤掉了算撤掉。
#[derive(Debug, Clone, Copy, PartialEq)]
enum Outcome {
    Pending,
    Done,
    Withdrawn,
}

fn outcome(id: &str, statuses: &HashMap<String, String>, divided: &HashMap<String, Vec<String>>, depth: usize) -> Outcome {
    let status = statuses.get(id).map(String::as_str).unwrap_or("");
    if status == crate::flow::DONE {
        return Outcome::Done;
    }
    if status == crate::flow::WITHDRAWN {
        return Outcome::Withdrawn;
    }
    // 拆分以主分支上的状态或拆分记录为准（拆分时两处都记）
    let Some(parts) = divided.get(id).filter(|_| depth < 16) else { return Outcome::Pending };
    let parts: Vec<Outcome> = parts.iter().map(|c| outcome(c, statuses, divided, depth + 1)).collect();
    if parts.is_empty() || parts.contains(&Outcome::Pending) {
        Outcome::Pending
    } else if parts.contains(&Outcome::Done) {
        Outcome::Done
    } else {
        Outcome::Withdrawn
    }
}

/// 拆出的需求（拆了多层的算到底）是不是全部完成、没有撤掉的。
fn all_done(id: &str, statuses: &HashMap<String, String>, divided: &HashMap<String, Vec<String>>, depth: usize) -> bool {
    match divided.get(id).filter(|_| depth < 16) {
        Some(parts) => parts.iter().all(|c| all_done(c, statuses, divided, depth + 1)),
        None => statuses.get(id).map(String::as_str) == Some(crate::flow::DONE),
    }
}

/// 需求结束（完成、拆分、撤掉）后，由需求接着修的 bug（从对话转来的）跟着走：
/// 需求完成（拆分的：拆出的需求都结束了、至少有一个完成）改为待验证，由集成测试确认；需求撤掉了（拆出的全撤掉了）退回未修复。
/// 每次都按主分支上的状态把所有转来的 bug 过一遍，只改还在修复中的，重复调用没有副作用。
pub(crate) async fn settle(app: &AppData, project: &Project) -> Result<()> {
    let events = app.events()?.events;
    let mine = |kind: &'static str| events.iter().filter(move |e| e.kind == kind && e.project_id.as_deref() == Some(project.id.as_str()));
    let repo = Repo::open(&project.path)?;
    let statuses: HashMap<String, String> = repo.requirements()?.into_iter().map(|r| (r.id, r.status)).collect();
    let mut divided: HashMap<String, Vec<String>> = Default::default();
    for e in mine("requirement_divided") {
        if let (Some(parent), Some(into)) = (e.data["requirement"].as_str(), e.data["into"].as_array()) {
            divided.entry(parent.to_string()).or_default().extend(into.iter().filter_map(|v| v.as_str().map(str::to_string)));
        }
    }
    for e in mine("vibe_closed") {
        let (Some(req), Some(chat)) = (e.data["requirement"].as_str(), e.data["chat"].as_str()) else { continue };
        let was_divided = divided.contains_key(req) && statuses.get(req).map(String::as_str) != Some(crate::flow::DONE);
        let (status, line) = match outcome(req, &statuses, &divided, 0) {
            Outcome::Pending => continue,
            Outcome::Done if was_divided && all_done(req, &statuses, &divided, 0) => (VERIFY, format!("需求 {req} 拆出的需求都已完成，等集成测试验证")),
            Outcome::Done if was_divided => (VERIFY, format!("需求 {req} 拆出的需求都已结束（有的撤掉了），等集成测试验证")),
            Outcome::Done => (VERIFY, format!("需求 {req} 已合并，等集成测试验证")),
            Outcome::Withdrawn if was_divided => (OPEN, format!("需求 {req} 拆出的需求都撤掉了，退回未修复")),
            Outcome::Withdrawn => (OPEN, format!("需求 {req} 撤掉了，退回未修复")),
        };
        for id in fixing_in(app, project, chat)? {
            let Ok(bug) = repo.bug(&id) else { continue };
            if bug.status != FIXING {
                continue;
            }
            repo.set_bug_status(&id, status)?;
            append_record(&bug.path, &format!("{} {line}", now().await))?;
            commit_file(&project.path, &bug.path, &format!("{id} {status}")).await?;
        }
    }
    Ok(())
}

/// 修它的对话结束了：合并了就改为待验证，没合并就退回未修复。
pub(crate) async fn chat_finished(app: &AppData, project: &Project, chat: &str, merged: bool) -> Result<()> {
    let ids = fixing_in(app, project, chat)?;
    let repo = Repo::open(&project.path)?;
    for id in ids {
        let Ok(bug) = repo.bug(&id) else { continue };
        if bug.status != FIXING {
            continue;
        }
        let (status, line) = if merged { (VERIFY, "修改已合并，等集成测试验证") } else { (OPEN, "对话结束，没有合并，退回未修复") };
        repo.set_bug_status(&id, status)?;
        append_record(&bug.path, &format!("{} {line}", now().await))?;
        commit_file(&project.path, &bug.path, &format!("{id} {status}")).await?;
    }
    Ok(())
}
