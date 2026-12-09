//! 目录页：看项目主目录或某个需求、对话工作区里的文件。只读。

use crate::session::git;
use anyhow::{Context, Result, bail};
use crewforge_engine::workspace::WorkspaceManager;
use crewforge_store::app::Project;
use serde::Serialize;
use std::path::{Path, PathBuf};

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
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        bail!("工作区写需求编号或对话编号：{workspace}");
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
