//! 升级项目里的框架副本（agent-playbook）：在单独的工作区和分支 `upgrade` 上把 Crewforge 内置的新版换进去，
//! 列出改动，人看过再合并。不经过模型：换文件、改版本号、补入口文档里的约定都由系统按固定规则做。
//!
//! 换的东西：`agent-playbook/` 下内置副本里的文件（覆盖或新增，项目里多出来的不删）、接入记录的框架版本、
//! 入口文档 `AGENTS.md` 里缺的约定（补在“## 项目记忆”前）、`scripts/check` 里没有的链接检查（补在门禁检查后）。

use crate::session::{UPGRADE, git};
use crate::standards::project_version;
use anyhow::{Context, Result, bail};
use crewforge_store::app::{AppData, Project};
use crewforge_store::scaffold::{PLAYBOOK_VERSION, entry_bullets, playbook_files};
use serde::Serialize;
use serde_json::json;
use std::path::Path;

const DIFF_LIMIT: usize = 100_000;
const LINKS_LINE: &str = "python3 agent-playbook/scripts/check_links.py";

#[derive(Debug, Clone, Serialize)]
pub struct View {
    /// 项目里的框架副本版本；没写为空
    pub version: String,
    pub builtin: String,
    /// 项目的副本和内置的不是同一版（文件内容有出入但版本号一样时也可以升级，界面上看 `files`）
    pub outdated: bool,
    /// 升级分支上还没合并的改动文件；空表示没有等人看的升级
    pub files: Vec<String>,
    pub diff: String,
    /// 升级之后项目自己的结构检查发现的问题（只提示，不拦合并）
    pub problems: Vec<String>,
    /// 没法自动做的事，需要人手工处理
    pub notes: Vec<String>,
}

fn worktree(app: &AppData, project: &Project) -> std::path::PathBuf {
    crewforge_engine::workspace::WorkspaceManager::new(app.root()).worktree_path(&project.path, UPGRADE)
}

async fn base(project: &Project) -> Result<String> {
    git(&project.path, &["branch", "--show-current"]).await
}

async fn pending(app: &AppData, project: &Project) -> Result<Vec<String>> {
    let wt = worktree(app, project);
    if !wt.join(".git").exists() {
        return Ok(Vec::new());
    }
    let base = base(project).await?;
    Ok(git(&wt, &["diff", "--name-only", "--no-renames", &format!("{base}...HEAD")]).await?.lines().map(str::to_string).collect())
}

pub async fn view(app: &AppData, project: &Project) -> Result<View> {
    let version = project_version(project);
    let files = pending(app, project).await?;
    let (diff, problems, notes) = if files.is_empty() {
        (String::new(), Vec::new(), Vec::new())
    } else {
        let wt = worktree(app, project);
        let base = base(project).await?;
        let diff = git(&wt, &["diff", &format!("{base}...HEAD")]).await?.chars().take(DIFF_LIMIT).collect();
        let last = app.events()?.events.into_iter().rev().find(|e| e.kind == "upgrade_prepared" && e.project_id.as_deref() == Some(project.id.as_str()));
        let list = |key: &str| last.as_ref().map(|e| e.data[key].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
        (diff, list("problems"), list("notes"))
    };
    Ok(View { outdated: version != PLAYBOOK_VERSION, version, builtin: PLAYBOOK_VERSION.into(), files, diff, problems, notes })
}

/// 在升级分支上换好新版并提交。已经有没合并的升级时先放弃它再重做。
pub async fn prepare(app: &mut AppData, project: &Project) -> Result<()> {
    if !project.path.join("agent-playbook").is_dir() {
        bail!("这个项目里没有 agent-playbook 目录，不是按框架接入的项目，没法升级");
    }
    let (wt, _) = crate::session::prepare_worktree(app.root(), &project.path, UPGRADE).await?;
    let base = base(project).await?;
    // 工作区回到主分支的样子再换：之前没合并的升级、没提交的残留都丢掉
    git(&wt, &["reset", "-q", "--hard", &base]).await?;
    git(&wt, &["clean", "-fdq"]).await?;

    let mut notes = Vec::new();
    for (path, content) in playbook_files() {
        write(&wt.join(path), content)?;
    }
    set_version(&wt)?;
    add_bullets(&wt)?;
    migrate_local_scripts(&wt, &mut notes)?;
    if !add_links_check(&wt)? {
        notes.push("scripts/check 里没有找到 check_gates.py 那一行，没法自动加上链接检查，请手工加：python3 agent-playbook/scripts/check_links.py".to_string());
    }

    if git(&wt, &["status", "--porcelain"]).await?.is_empty() {
        app.append_event("upgrade_prepared", Some(&project.id), json!({"files": [], "problems": [], "notes": notes}))?;
        bail!("框架副本已经是 {PLAYBOOK_VERSION}，没有要升级的");
    }
    git(&wt, &["add", "-A"]).await?;
    git(&wt, &["-c", "user.name=Crewforge", "-c", "user.email=crewforge@crewforge.local", "commit", "-q", "-m", &format!("升级框架副本到 {PLAYBOOK_VERSION}")]).await?;
    let problems = structure_problems(&wt).await;
    app.append_event("upgrade_prepared", Some(&project.id), json!({"files": pending(app, project).await?, "problems": problems, "notes": notes}))
}

fn write(path: &Path, content: &str) -> Result<()> {
    std::fs::create_dir_all(path.parent().context("路径无效")?)?;
    std::fs::write(path, content).with_context(|| format!("无法写入 {}", path.display()))
}

/// 接入记录里的“框架版本：x”改成内置版本；没有这一行就不动。
fn set_version(wt: &Path) -> Result<()> {
    let path = wt.join("docs/接入记录.md");
    let Ok(text) = std::fs::read_to_string(&path) else { return Ok(()) };
    let lines: Vec<String> = text.lines().map(|l| if l.starts_with("框架版本：") { format!("框架版本：{PLAYBOOK_VERSION}") } else { l.to_string() }).collect();
    let mut out = lines.join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    write(&path, &out)
}

/// 入口文档里缺的约定补在“## 项目记忆”前（没有这一节就补在末尾）。已经有的不重复。
fn add_bullets(wt: &Path) -> Result<()> {
    let path = wt.join("AGENTS.md");
    let Ok(mut text) = std::fs::read_to_string(&path) else { return Ok(()) };
    let missing: Vec<String> = entry_bullets().into_iter().filter(|(marker, line)| !line.is_empty() && !text.contains(marker)).map(|(_, line)| line).collect();
    if missing.is_empty() {
        return Ok(());
    }
    let block = missing.join("\n") + "\n";
    match text.find("\n## 项目记忆") {
        Some(at) => text.insert_str(at + 1, &(block + "\n")),
        None => {
            if !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&block);
        }
    }
    write(&path, &text)
}

/// 更早的版本把 check_links.py、check_unit_gate.py 放在项目自己的 scripts/ 下；现在由框架副本提供。
/// 有本地副本就删掉，scripts/check 里的调用改指框架副本，知识地图里对它们的登记去掉（登记空了的条目整条去掉）。
fn migrate_local_scripts(wt: &Path, notes: &mut Vec<String>) -> Result<()> {
    let mut moved = Vec::new();
    for name in ["check_links.py", "check_unit_gate.py"] {
        let local = wt.join("scripts").join(name);
        if !local.is_file() {
            continue;
        }
        std::fs::remove_file(&local)?;
        let check = wt.join("scripts/check");
        if let Ok(text) = std::fs::read_to_string(&check) {
            write(&check, &text.replace(&format!("python3 scripts/{name}"), &format!("python3 agent-playbook/scripts/{name}")))?;
        }
        moved.push(format!("scripts/{name}"));
    }
    if moved.is_empty() {
        return Ok(());
    }
    let path = wt.join("knowledge-map.json");
    if let Ok(text) = std::fs::read_to_string(&path) {
        match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(mut map) => {
                if let Some(entries) = map["map"].as_array_mut() {
                    for entry in entries.iter_mut() {
                        if let Some(code) = entry["code"].as_array_mut() {
                            code.retain(|c| !c.as_str().is_some_and(|c| moved.iter().any(|m| m == c)));
                        }
                    }
                    entries.retain(|e| !(e["code"].as_array().is_some_and(Vec::is_empty) && e["docs"].as_array().is_none_or(Vec::is_empty)));
                }
                write(&path, &(serde_json::to_string_pretty(&map)? + "\n"))?;
            }
            Err(_) => notes.push(format!("knowledge-map.json 读不出来，没法去掉对 {} 的登记，请手工处理", moved.join("、"))),
        }
    }
    Ok(())
}

/// scripts/check 里没有链接检查就加在 check_gates.py 那一行后面。找不到位置返回 false。
fn add_links_check(wt: &Path) -> Result<bool> {
    let path = wt.join("scripts/check");
    let Ok(text) = std::fs::read_to_string(&path) else { return Ok(true) };
    if text.contains("check_links.py") {
        return Ok(true);
    }
    let Some(at) = text.lines().position(|l| l.contains("check_gates.py")) else { return Ok(false) };
    let mut lines: Vec<&str> = text.lines().collect();
    lines.insert(at + 1, LINKS_LINE);
    let mut out = lines.join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    write(&path, &out)?;
    Ok(true)
}

/// 升级后在升级分支上跑项目的链接检查，把问题挑出来。跑不了返回一条说明。
async fn structure_problems(wt: &Path) -> Vec<String> {
    let script = wt.join("agent-playbook/scripts/check_links.py");
    let out = tokio::time::timeout(std::time::Duration::from_secs(30), tokio::process::Command::new("python3").arg("-B").arg(&script).current_dir(wt).kill_on_drop(true).output()).await;
    match out {
        Ok(Ok(out)) => String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.strip_prefix("✗ ").map(str::to_string)).collect(),
        _ => vec!["升级后的结构检查没能运行".to_string()],
    }
}

/// 看过之后同意合并。
pub async fn accept(app: &mut AppData, project: &Project) -> Result<()> {
    if pending(app, project).await?.is_empty() {
        bail!("现在没有等你看的升级");
    }
    crate::flow::merge(project, UPGRADE, &format!("升级框架副本到 {PLAYBOOK_VERSION}")).await?;
    app.append_event("upgrade_merged", Some(&project.id), json!({"version": PLAYBOOK_VERSION}))
}

/// 放弃还没合并的升级。
pub async fn discard(app: &mut AppData, project: &Project) -> Result<()> {
    if pending(app, project).await?.is_empty() {
        bail!("没有要放弃的升级");
    }
    let wt = worktree(app, project);
    git(&wt, &["reset", "-q", "--hard", &base(project).await?]).await?;
    Ok(())
}
