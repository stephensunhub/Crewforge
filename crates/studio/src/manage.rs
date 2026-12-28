//! 公司和项目的基础资料（Crewforge 自己的数据）的管理里，要动到工作区的部分：删项目时清掉 Crewforge 建的工作区。
//! 项目仓库本身（文件、分支、提交）一律不动。

use crate::session::git;
use anyhow::{Context, Result};
use crewforge_engine::workspace::WorkspaceManager;
use crewforge_store::app::{AppData, Project};

/// 从 Crewforge 移除项目：先把 Crewforge 建的工作区（需求、对话、架构会话、测试等）从项目仓库里注销并删掉
/// （没提交的改动丢弃，分支保留），再删登记。仓库目录已经不在时只删工作区目录。正在执行的由调用方先拦住。
pub async fn delete_project(app: &mut AppData, project_id: &str) -> Result<Project> {
    let project = app.projects()?.into_iter().find(|p| p.id == project_id).with_context(|| format!("项目不存在：{project_id}"))?;
    // 导入中的：分支是这次导入建的，要一起删，否则下次导入会被它挡住。先核对，有别的提交就什么都不动
    if project.importing {
        crate::import::ensure_branch_disposable(app, &project).await?;
    }
    let base = WorkspaceManager::new(app.root()).worktree_path(&project.path, "_").parent().map(|p| p.to_path_buf()).context("无效的工作区路径")?;
    let repo = project.path.join(".git").exists();
    // 先停掉在这些工作区里运行的产品服务和浏览器；数据没删干净的下次启动应用会再删
    let _ = crewforge_engine::debug::release_project(app.root(), &base).await;
    if base.is_dir() {
        for entry in std::fs::read_dir(&base)?.flatten() {
            let dir = entry.path();
            if repo && dir.join(".git").exists() {
                // 注销失败（比如已经损坏）也接着删目录，最后 prune 收尾
                let _ = git(&project.path, &["worktree", "remove", "--force", &dir.to_string_lossy()]).await;
            }
        }
        std::fs::remove_dir_all(&base).with_context(|| format!("无法删除工作区 {}", base.display()))?;
    }
    if repo {
        let _ = git(&project.path, &["worktree", "prune"]).await;
    }
    if project.importing {
        crate::import::drop_branch(&project).await?;
        app.remove_import_state(project_id)?;
    }
    app.delete_project(project_id)
}
