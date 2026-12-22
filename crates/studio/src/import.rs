//! 已有的目录怎么进 Crewforge（设计见 docs/design-import-project.md）。
//!
//! 现在做了第一步：预检（只看不写），以及把已经是 Crewforge 项目的目录直接登记回来。
//! 调查、基线和接入分支还没做，能导入的普通仓库目前只给出结论。

use crate::session::git;
use anyhow::{Context, Result, bail};
use crewforge_store::app::{AppData, Project};
use serde::Serialize;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Crewforge 自己建的分支的第一段。现有流程遇到同名分支会直接拿来用，其中几个会重置到主分支。
const RESERVED: &[&str] = &["import", "arch", "upgrade", "review", "aitest", "req", "vibe"];
/// Crewforge 按固定格式读的文档目录。
const FIXED_DOCS: &[&str] = &["docs/需求/", "docs/任务/", "docs/设计/", "docs/用例/", "docs/bug/"];
/// 新建项目时一定会有的文件；缺一个就不能直接登记。
const REQUIRED: &[&str] = &[
    "AGENTS.md", "docs/接入记录.md", "knowledge-map.json", "quality-gates.json", "agent-playbook/core.md",
    "agent-playbook/scripts/check_gates.py", "scripts/check", "scripts/verify",
];
const AUTHOR: &str = "crewforge@crewforge.local";
/// 新建项目时先提交、紧接着记事件，两者相差不会超过这么久（毫秒）。
const CREATED_WITHIN: i64 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// 不能用，原因在 `problems`
    Blocked,
    /// 已经是 Crewforge 项目，直接登记
    Crewforge,
    /// 普通仓库，可以走导入
    Importable,
}

#[derive(Debug, Clone, Serialize)]
pub struct Preflight {
    pub kind: Kind,
    pub problems: Vec<String>,
    /// 不拦，但要知道的
    pub notes: Vec<String>,
    /// 主目录现在的分支，之后就是主分支
    pub branch: String,
    /// 登记时预填的基础资料：以前登记过就用移除时的，否则名称取入口文档的标题或目录名
    pub name: String,
    pub description: String,
    pub scope: String,
}

/// 以前在这个位置登记过、后来移除的同一个项目。
struct Removed {
    id: String,
    path: PathBuf,
    data: Value,
}

struct Checked {
    view: Preflight,
    removed: Option<Removed>,
}

/// 看一个目录能不能进 Crewforge，不写任何文件。
pub async fn preflight(app: &AppData, path: &Path) -> Result<Preflight> {
    Ok(check(app, path).await?.view)
}

/// 把已经是 Crewforge 项目的目录登记回来。以前移除过的沿用原来的项目编号，事件和执行记录接得上。
pub async fn reconnect(app: &mut AppData, company_id: &str, name: &str, description: &str, scope: &str, path: &Path) -> Result<Project> {
    let Checked { view, removed } = check(app, path).await?;
    match view.kind {
        Kind::Crewforge => {}
        Kind::Blocked => bail!("不能登记：\n- {}", view.problems.join("\n- ")),
        Kind::Importable => bail!("这个仓库还不是 Crewforge 项目，不能直接登记"),
    }
    let (id, path) = match removed {
        Some(r) => (Some(r.id), r.path),
        None => (None, path.to_path_buf()),
    };
    let root = first_commit(&path).await?.0;
    app.register_project(id, company_id, name, description, scope, &path, &root)
}

async fn check(app: &AppData, path: &Path) -> Result<Checked> {
    let folder = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut view = Preflight { kind: Kind::Blocked, problems: Vec::new(), notes: Vec::new(), branch: String::new(), name: folder, description: String::new(), scope: String::new() };
    macro_rules! blocked {
        ($($reason:tt)*) => {{
            view.problems.push(format!($($reason)*));
            return Ok(Checked { view, removed: None });
        }};
    }

    if !path.is_absolute() {
        blocked!("项目路径要用绝对路径：{}", path.display());
    }
    // 打不开就是不能用，原因直接给人看
    let real = match path.canonicalize() {
        Ok(real) if real.is_dir() => real,
        _ => blocked!("目录不存在或打不开：{}", path.display()),
    };
    if let Some(p) = app.projects()?.iter().find(|p| same_place(&p.path, &real)) {
        blocked!("这个目录已经登记为项目“{}”", p.name);
    }
    let Ok(top) = git(&real, &["rev-parse", "--show-toplevel"]).await else {
        blocked!("这里不是 git 仓库（或是没有工作目录的裸仓库）。先在这个目录里建好仓库并提交");
    };
    if !same_place(Path::new(&top), &real) {
        blocked!("要选仓库的根目录：{top}");
    }
    let dirs = git(&real, &["rev-parse", "--path-format=absolute", "--git-dir", "--git-common-dir"]).await?;
    if dirs.lines().next() != dirs.lines().nth(1) {
        blocked!("这是另一个仓库的附加工作区（git worktree），请选那个仓库的主目录");
    }
    if git(&real, &["rev-parse", "-q", "--verify", "HEAD"]).await.is_err() {
        blocked!("仓库还没有任何提交，先提交一次");
    }
    view.branch = git(&real, &["branch", "--show-current"]).await?;
    if view.branch.is_empty() {
        blocked!("仓库处于游离 HEAD，先切到主分支");
    }

    if !git(&real, &["status", "--porcelain"]).await?.is_empty() {
        view.notes.push("有没提交的改动：Crewforge 只看已提交的内容，合并前要先提交或处理好".into());
    }
    // 之后的工作区都从提交里检出，所以只认已提交的文件
    let tracked = git(&real, &["ls-tree", "-r", "--name-only", "HEAD"]).await?;
    let tracked: Vec<&str> = tracked.lines().collect();
    if let Ok(entry) = git(&real, &["show", "HEAD:AGENTS.md"]).await
        && let Some(title) = entry.lines().next().and_then(|l| l.strip_prefix("# "))
    {
        view.name = title.trim().into();
    }

    if is_crewforge(&real, &tracked).await? {
        view.kind = Kind::Crewforge;
        // 新克隆下来的仓库没有这个设置（它不随仓库走）
        if git(&real, &["config", "core.hooksPath"]).await.is_err() {
            view.notes.push("这个克隆没启用提交时的检查，要启用就在仓库里运行 git config core.hooksPath .githooks；合并前的检查不受影响".into());
        }
        let removed = removed(app, &real).await?;
        if let Some(r) = &removed {
            let field = |key: &str| r.data[key].as_str().unwrap_or_default().to_string();
            (view.name, view.description, view.scope) = (field("name"), field("description"), field("scope"));
        }
        return Ok(Checked { view, removed });
    }

    let branches = git(&real, &["for-each-ref", "--format=%(refname:strip=2)", "refs/heads"]).await?;
    // 只看第一段：有 arch/x 时建不了 arch；macOS 的文件系统不分大小写，Review 和 review 是同一个
    let taken: Vec<&str> = branches.lines().filter(|b| RESERVED.contains(&b.split('/').next().unwrap_or(b).to_lowercase().as_str())).collect();
    if !taken.is_empty() {
        view.problems.push(format!("这些分支的名字 Crewforge 要用，会冲突，先改名：{}", taken.join("、")));
    }
    let mut foreign = Vec::new();
    for file in tracked.iter().filter(|f| f.ends_with(".md") && FIXED_DOCS.iter().any(|d| f.starts_with(d))) {
        if !fits(file, &git(&real, &["show", &format!("HEAD:{file}")]).await?) {
            foreign.push(*file);
        }
    }
    if !foreign.is_empty() {
        let more = if foreign.len() > 5 { format!(" 等 {} 个", foreign.len()) } else { String::new() };
        view.problems.push(format!("这些文档放在 Crewforge 按固定格式读的目录里，但格式不同，先挪到别的目录：{}{more}", foreign[..foreign.len().min(5)].join("、")));
    }
    if view.problems.is_empty() {
        view.kind = Kind::Importable;
    }
    Ok(Checked { view, removed: None })
}

fn same_place(a: &Path, real: &Path) -> bool {
    a.canonicalize().is_ok_and(|a| a == real)
}

/// 接入文件齐全，并且历史里有 Crewforge 的提交。
/// 只看文件不够：手工接入过 agent-playbook 的仓库文件也可能齐全，它的 review 等分支却是用户自己的，登记后会被重置。
async fn is_crewforge(root: &Path, tracked: &[&str]) -> Result<bool> {
    if !REQUIRED.iter().all(|f| tracked.contains(f)) {
        return Ok(false);
    }
    let record = git(root, &["show", "HEAD:docs/接入记录.md"]).await?;
    let gates = git(root, &["show", "HEAD:quality-gates.json"]).await?;
    let check = git(root, &["show", "HEAD:scripts/check"]).await?;
    let gates_ok = serde_json::from_str::<Value>(&gates).is_ok_and(|v| v["gates"].is_object());
    Ok(record.lines().any(|l| l.starts_with("框架版本："))
        && gates_ok
        && check.contains("agent-playbook/scripts/check_gates.py")
        && !git(root, &["log", "-1", "--format=%H", "--fixed-strings", &format!("--author={AUTHOR}")]).await?.is_empty())
}

/// 文件名和内容是不是 Crewforge 的写法。
fn fits(path: &str, text: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let numbered = |name: &str| name.split_once('-').is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    if path.starts_with("docs/用例/") {
        text.lines().any(|l| l.starts_with("## C-"))
    } else if path.starts_with("docs/bug/") {
        name.strip_prefix('B').is_some_and(numbered) && text.lines().any(|l| l.starts_with("用例："))
    } else if path.starts_with("docs/需求/") {
        numbered(name) && text.lines().any(|l| l.starts_with("状态："))
    } else {
        numbered(name)
    }
}

/// 最早一次提交：(编号, 提交时间的毫秒数)。
async fn first_commit(root: &Path) -> Result<(String, i64)> {
    let lines = git(root, &["log", "--max-parents=0", "--format=%ct %H", "HEAD"]).await?;
    let (time, hash) = lines.lines().filter_map(|l| l.split_once(' ')).filter_map(|(t, h)| Some((t.parse::<i64>().ok()?, h))).min().context("读不到最早一次提交")?;
    Ok((hash.to_string(), time * 1000))
}

/// 找以前移除的登记。同一个位置可能已经换成别的项目，所以还要核对最早一次提交：
/// 登记回来过的，事件里记了它的编号；新建的没记，但新建时先提交再记事件，提交时间要和当时的 `project_created` 对得上。
async fn removed(app: &AppData, real: &Path) -> Result<Option<Removed>> {
    let events = app.events()?.events;
    let Some((id, path, data)) = events.iter().rev().filter(|e| e.kind == "project_deleted").find_map(|e| {
        let path = PathBuf::from(e.data["path"].as_str()?);
        same_place(&path, real).then(|| (e.project_id.clone(), path, e.data.clone()))
    }) else {
        return Ok(None);
    };
    let Some(id) = id else { return Ok(None) };
    let (hash, time) = first_commit(real).await?;
    let of = |kind: &str| events.iter().rev().find(|e| e.kind == kind && e.project_id.as_ref() == Some(&id));
    let same = match (of("project_reconnected"), of("project_created")) {
        (Some(e), _) => e.data["root"] == hash.as_str(),
        (None, Some(e)) => (0..=CREATED_WITHIN).contains(&(e.at - time)),
        (None, None) => false,
    };
    Ok(same.then_some(Removed { id, path, data }))
}
