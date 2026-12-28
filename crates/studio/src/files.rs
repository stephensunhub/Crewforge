//! 目录页：看项目主目录或某个需求、对话工作区里的文件。只读。

use crate::session::git;
use anyhow::{Context, Result, bail};
use crewforge_engine::workspace::WorkspaceManager;
use crewforge_store::app::Project;
use serde::Serialize;
use std::path::{Path, PathBuf};

/// 搜索最多返回这么多处，多了提示缩小范围。
const MAX_HITS: usize = 200;

/// 超过这个大小的文件不读内容。
const LIMIT: u64 = 400_000;

#[derive(Debug, Clone, Serialize)]
pub struct Listing {
    /// 正在看的目录
    pub root: String,
    /// 相对路径，不含 `.gitignore` 忽略的
    pub files: Vec<String>,
    /// 相对主分支改过或新增的（只对分支工作区有意义）
    pub changed: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Content {
    pub text: String,
    /// 不能显示内容时的原因
    pub note: String,
}

/// workspace 为空是项目主目录，否则是需求（001）或对话（v1）的工作区。
pub fn root_of(data_root: &Path, project: &Project, workspace: &str) -> Result<PathBuf> {
    if workspace.is_empty() {
        return Ok(project.path.clone());
    }
    let digits = workspace.strip_prefix('v').unwrap_or(workspace);
    if workspace != crate::session::ARCH && (digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit())) {
        bail!("工作区写需求编号、对话编号或 arch：{workspace}");
    }
    let path = WorkspaceManager::new(data_root).worktree_path(&project.path, workspace);
    if !path.join(".git").exists() {
        bail!("这个需求或对话还没有工作区");
    }
    Ok(path)
}

pub async fn list(data_root: &Path, project: &Project, workspace: &str) -> Result<Listing> {
    let root = root_of(data_root, project, workspace)?;
    // 已跟踪的加上没忽略的新文件；已经删掉但还在索引里的不列
    let all = git(&root, &["ls-files", "--cached", "--others", "--exclude-standard"]).await?;
    let mut files: Vec<String> = all.lines().filter(|f| root.join(f).symlink_metadata().is_ok()).map(str::to_string).collect();
    files.sort();
    files.dedup();
    let changed = if workspace.is_empty() {
        Vec::new()
    } else {
        let base = git(&project.path, &["branch", "--show-current"]).await?;
        let diff = git(&root, &["diff", "--name-only", &base]).await?;
        let new = git(&root, &["ls-files", "--others", "--exclude-standard"]).await?;
        diff.lines().chain(new.lines()).map(str::to_string).collect()
    };
    Ok(Listing { root: root.to_string_lossy().into_owned(), files, changed })
}

/// 一个改过的文件。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Change {
    pub path: String,
    /// 新增 | 修改 | 删除
    pub status: &'static str,
    pub added: usize,
    pub removed: usize,
    /// 逐行对比；不能显示时是空的，原因在 `note`
    pub text: String,
    pub note: String,
}

/// 工作区从主分支分出来以后改了什么，包括还没提交的和新文件。项目主目录是还没提交的改动。只读，不动 git 的暂存区。
pub async fn changes(data_root: &Path, project: &Project, workspace: &str) -> Result<Vec<Change>> {
    let root = root_of(data_root, project, workspace)?;
    let from = if workspace.is_empty() {
        "HEAD".to_string()
    } else {
        // 从分出来的地方比：主分支后来的改动不算它的
        let main = git(&project.path, &["branch", "--show-current"]).await?;
        git(&root, &["merge-base", "HEAD", &main]).await?
    };
    let diff = git(&root, &["diff", "--no-color", "--no-ext-diff", "--no-renames", &from]).await?;
    let mut all: Vec<Change> = format!("\n{diff}").split("\ndiff --git ").skip(1).map(one_change).collect();
    for path in git(&root, &["ls-files", "--others", "--exclude-standard"]).await?.lines() {
        // 链接可能指到工作区外面，不读
        let full = root.join(path);
        let readable = full.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() <= LIMIT);
        let text = if readable { std::fs::read_to_string(&full).ok().filter(|t| !t.contains('\0')) } else { None };
        let text: String = text.iter().flat_map(|t| t.lines()).map(|l| format!("+{l}\n")).collect();
        let note = if text.is_empty() { "空文件、不是文本，或太大不显示" } else { "" };
        all.push(Change { path: path.into(), status: "新增", added: text.lines().count(), removed: 0, text, note: note.into() });
    }
    all.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(all)
}

/// `git diff` 里一个文件的那一段（去掉了开头的 `diff --git `）。
fn one_change(part: &str) -> Change {
    let (head, body) = part.split_once("\n@@").map_or((part, String::new()), |(head, body)| (head, format!("@@{body}")));
    let name = |mark: &str| head.lines().find_map(|l| l.strip_prefix(mark)).map(|p| p.trim_matches('"').trim_end_matches('\t').to_string());
    // 二进制和空文件没有 +++ 行，用第一行里的
    let path = name("+++ b/").or_else(|| name("--- a/")).unwrap_or_else(|| head.lines().next().and_then(|l| l.split_once(" b/")).map(|(_, p)| p.trim_matches('"').to_string()).unwrap_or_default());
    let status = if head.contains("\nnew file") { "新增" } else if head.contains("\ndeleted file") { "删除" } else { "修改" };
    let count = |mark: char| body.lines().filter(|l| l.starts_with(mark)).count();
    let (added, removed) = (count('+'), count('-'));
    let long = body.len() as u64 > LIMIT;
    let note = if long { "改动太长，不在这里显示" } else if body.is_empty() { "不是文本文件，或没有改内容" } else { "" };
    Change { path, status, added, removed, text: if long { String::new() } else { body }, note: note.into() }
}

/// 解析成绝对路径，并确认没有跑出工作区（含符号链接）。
pub fn resolve(data_root: &Path, project: &Project, workspace: &str, path: &str) -> Result<PathBuf> {
    let root = root_of(data_root, project, workspace)?;
    let root = root.canonicalize().with_context(|| format!("目录不存在：{}", root.display()))?;
    let full = root.join(path).canonicalize().with_context(|| format!("文件不存在：{path}"))?;
    if !full.starts_with(&root) || full.starts_with(root.join(".git")) {
        bail!("不能读工作区之外的文件：{path}");
    }
    Ok(full)
}

pub fn read(data_root: &Path, project: &Project, workspace: &str, path: &str) -> Result<Content> {
    let full = resolve(data_root, project, workspace, path)?;
    let size = full.metadata()?.len();
    if size > LIMIT {
        return Ok(Content { text: String::new(), note: format!("文件有 {} KB，超过 {} KB 不在这里显示", size / 1000, LIMIT / 1000) });
    }
    let bytes = std::fs::read(&full)?;
    match String::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => Ok(Content { text, note: String::new() }),
        _ => Ok(Content { text: String::new(), note: "不是文本文件".into() }),
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Hit {
    pub path: String,
    /// 从 1 开始
    pub line: usize,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Found {
    pub hits: Vec<Hit>,
    /// 命中太多，只给了前面一部分
    pub truncated: bool,
}

/// 在工作区的文本文件里找一段字（不分大小写、不是正则）。范围和 `list` 一致：已跟踪的加上没被忽略的新文件。
pub async fn search(data_root: &Path, project: &Project, workspace: &str, query: &str) -> Result<Found> {
    let query = query.trim();
    if query.chars().count() < 2 {
        bail!("至少输入两个字再搜");
    }
    if query.chars().count() > 200 || query.contains('\n') {
        bail!("搜索内容太长，或含有换行");
    }
    let root = root_of(data_root, project, workspace)?;
    // quotepath=false：中文文件名按原样输出；-I 跳过二进制；-e 之后才是内容，以 - 开头也不会被当成选项
    let out = tokio::process::Command::new("git")
        .current_dir(&root)
        .args(["-c", "core.quotepath=false", "grep", "-n", "-I", "-i", "-F", "--no-color", "--untracked", "-e", query, "--", "."])
        .output()
        .await
        .context("无法运行 git")?;
    // 退出码 1 是没有命中
    if !out.status.success() && out.status.code() != Some(1) {
        bail!("搜索失败：{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let mut hits = Vec::new();
    let mut truncated = false;
    for row in String::from_utf8_lossy(&out.stdout).lines() {
        let mut parts = row.splitn(3, ':');
        let (Some(path), Some(line), Some(text)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let Ok(line) = line.parse::<usize>() else { continue };
        // 符号链接不跟，和读文件时一样；已经删掉但还在索引里的也不列
        if !root.join(path).symlink_metadata().is_ok_and(|m| m.is_file()) {
            continue;
        }
        if hits.len() == MAX_HITS {
            truncated = true;
            break;
        }
        hits.push(Hit { path: path.to_string(), line, text: text.trim().chars().take(200).collect() });
    }
    Ok(Found { hits, truncated })
}
