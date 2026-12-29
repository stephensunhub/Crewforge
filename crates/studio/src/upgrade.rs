//! 更新项目里的检查脚本，顺带把旧布局（agent-playbook/ 框架副本）迁过来。在单独的工作区和分支 `upgrade` 上做，
//! 列出改动，人看过再合并。不经过模型：换文件、改路径、补入口文档里的约定都由系统按固定规则做。
//!
//! 换的东西：`scripts/crewforge/` 下的检查脚本；旧框架副本里框架自带的文件删掉（项目自己放进去的不动），
//! 脚本和配置里对旧路径的引用改过来；`AGENTS.md`、`CLAUDE.md` 里让人读旧协议的行去掉，缺的约定补上。

use crewforge_engine::workspace::git_as_system;
use crate::session::{UPGRADE, git};
use crate::standards::check_script;
use anyhow::{Context, Result, bail};
use crewforge_store::app::{AppData, Project};
use crewforge_store::scaffold::{entry_bullets, script_files};
use serde::Serialize;
use serde_json::json;
use std::path::Path;

const DIFF_LIMIT: usize = 100_000;
const LINKS_LINE: &str = "python3 scripts/crewforge/check_links.py";
const OLD_DIR: &str = "agent-playbook";
const OLD_SCRIPTS: &str = "agent-playbook/scripts/";
/// 旧框架副本里框架自带的文件。
const OLD_FILES: &[&str] = &[
    "core.md", "templates.md", "README.md", "CHANGELOG.md", "playbooks/onboard.md", "playbooks/standards.md", "playbooks/alignment.md",
    "playbooks/maintain.md", "playbooks/evolve.md", "playbooks/spec.md", "scripts/check_knowledge.py", "scripts/guard.py",
    "scripts/check_gates.py", "scripts/check_links.py", "scripts/check_unit_gate.py", "scripts/test_check_knowledge.py",
    "scripts/test_quality_gates.py", "scripts/test_spec_checks.py",
];
/// 里面写着脚本路径、要跟着改的文件。
const CALLERS: &[&str] = &["scripts/check", "scripts/verify", ".githooks/commit-msg", "quality-gates.json"];
const COMMIT: &str = "更新检查脚本";

#[derive(Debug, Clone, Serialize)]
pub struct View {
    /// 还是旧的框架副本布局
    pub old_layout: bool,
    /// 检查脚本不是内置的这一版，或还没迁移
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

/// 项目的检查脚本需要更新或迁移。
pub(crate) fn outdated(root: &Path) -> bool {
    root.join(OLD_DIR).join("core.md").is_file() || script_files().iter().any(|(path, content)| std::fs::read_to_string(root.join(path)).ok().as_deref() != Some(*content))
}

pub async fn view(app: &AppData, project: &Project) -> Result<View> {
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
    Ok(View { old_layout: project.path.join(OLD_DIR).join("core.md").is_file(), outdated: outdated(&project.path), files, diff, problems, notes })
}

/// 在升级分支上换好新版并提交。已经有没合并的升级时先放弃它再重做。
pub async fn prepare(app: &mut AppData, project: &Project) -> Result<()> {
    if !project.path.join(OLD_DIR).is_dir() && !project.path.join("scripts/crewforge").is_dir() {
        bail!("这个项目里没有 Crewforge 的检查脚本，没法更新");
    }
    let (wt, _) = crate::session::prepare_worktree(app.root(), &project.path, UPGRADE).await?;
    let base = base(project).await?;
    // 工作区回到主分支的样子再换：之前没合并的升级、没提交的残留都丢掉
    git(&wt, &["reset", "-q", "--hard", &base]).await?;
    git(&wt, &["clean", "-fdq"]).await?;

    let mut notes = Vec::new();
    for (path, content) in script_files() {
        write(&wt.join(path), content)?;
    }
    add_bullets(&wt)?;
    migrate_local_scripts(&wt, &mut notes)?;
    drop_old_copy(&wt, &mut notes)?;
    if !add_links_check(&wt)? {
        notes.push(format!("scripts/check 里没有找到 check_gates.py 那一行，没法自动加上链接检查，请手工加：{LINKS_LINE}"));
    }
    if git(&wt, &["status", "--porcelain"]).await?.is_empty() {
        app.append_event("upgrade_prepared", Some(&project.id), json!({"files": [], "problems": [], "notes": notes}))?;
        bail!("检查脚本已经是最新的，没有要改的");
    }
    git(&wt, &["add", "-A"]).await?;
    let left = git(&wt, &["grep", "--cached", "-l", OLD_DIR, "--", ".", ":(exclude)scripts/crewforge"]).await.unwrap_or_default();
    if !left.trim().is_empty() {
        notes.push(format!("这些文件里还提到 {OLD_DIR}，看一下要不要改：{}", left.lines().collect::<Vec<_>>().join("、")));
    }
    git_as_system(&wt, &["commit", "-q", "-m", COMMIT]).await?;
    let problems = structure_problems(&wt).await;
    app.append_event("upgrade_prepared", Some(&project.id), json!({"files": pending(app, project).await?, "problems": problems, "notes": notes}))
}

fn write(path: &Path, content: &str) -> Result<()> {
    std::fs::create_dir_all(path.parent().context("路径无效")?)?;
    std::fs::write(path, content).with_context(|| format!("无法写入 {}", path.display()))
}

/// 删掉旧框架副本里框架自带的文件，把对它的引用改到新位置。
fn drop_old_copy(wt: &Path, notes: &mut Vec<String>) -> Result<()> {
    let old = wt.join(OLD_DIR);
    if !old.is_dir() {
        return Ok(());
    }
    for name in OLD_FILES {
        match std::fs::remove_file(old.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e).with_context(|| format!("无法删除 {OLD_DIR}/{name}")),
            _ => {}
        }
    }
    // 只删空目录：项目自己放进去的文件留着
    for dir in ["playbooks", "scripts", ""] {
        let _ = std::fs::remove_dir(old.join(dir));
    }
    if old.is_dir() {
        notes.push(format!("{OLD_DIR}/ 里还有项目自己放的文件，没有删"));
    }
    for name in CALLERS {
        let path = wt.join(name);
        if let Ok(text) = std::fs::read_to_string(&path) {
            if text.contains(OLD_SCRIPTS) {
                write(&path, &text.replace(OLD_SCRIPTS, "scripts/crewforge/"))?;
            }
        }
    }
    drop_lines(wt, "AGENTS.md", &["开始任务前阅读并遵守 agent-playbook/core.md。"])?;
    drop_lines(wt, "CLAUDE.md", &["@agent-playbook/core.md"])
}

/// 去掉整行一样的内容；别的写法不猜，由“还提到”的提示交给人看。
fn drop_lines(wt: &Path, name: &str, unwanted: &[&str]) -> Result<()> {
    let path = wt.join(name);
    let Ok(text) = std::fs::read_to_string(&path) else { return Ok(()) };
    let kept: String = text.split_inclusive('\n').filter(|l| !unwanted.contains(&l.trim())).collect();
    if kept != text {
        write(&path, &kept)?;
    }
    Ok(())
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

/// 更早的版本把 check_links.py、check_unit_gate.py 放在项目自己的 scripts/ 下；现在放在 scripts/crewforge/。
/// 有本地副本就删掉，scripts/check 里的调用改过来，知识地图里对它们的登记去掉（登记空了的条目整条去掉）。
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
            write(&check, &text.replace(&format!("python3 scripts/{name}"), &format!("python3 scripts/crewforge/{name}")))?;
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
    let script = check_script(wt, "check_links.py");
    let out = tokio::time::timeout(std::time::Duration::from_secs(30), tokio::process::Command::new("python3").arg("-B").arg(&script).current_dir(wt).kill_on_drop(true).output()).await;
    match out {
        Ok(Ok(out)) => String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.strip_prefix("✗ ").map(str::to_string)).collect(),
        _ => vec!["升级后的结构检查没能运行".to_string()],
    }
}

/// 看过之后同意合并。
pub async fn accept(app: &mut AppData, project: &Project) -> Result<()> {
    if pending(app, project).await?.is_empty() {
        bail!("现在没有等你看的更新");
    }
    crate::flow::merge(project, UPGRADE, COMMIT).await?;
    app.append_event("upgrade_merged", Some(&project.id), json!({}))
}

/// 放弃还没合并的升级。
pub async fn discard(app: &mut AppData, project: &Project) -> Result<()> {
    if pending(app, project).await?.is_empty() {
        bail!("没有要放弃的更新");
    }
    let wt = worktree(app, project);
    git(&wt, &["reset", "-q", "--hard", &base(project).await?]).await?;
    Ok(())
}
