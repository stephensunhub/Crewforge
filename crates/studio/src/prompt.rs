//! 组装会话要带的内容。引擎以 `--setting-sources ""` 启动，不会自己加载 CLAUDE.md，所以这里显式带上。

use crate::role::Role;
use std::path::Path;

/// 系统提示：角色职责和通用协议里与它相关的章节。
pub fn system(role: Role, workdir: &Path) -> String {
    let mut text = format!(
        "{}\n\n用中文回答。任务状态框（docs/任务/ 里的 [ ] [x] 等）只由系统改。不要自己切换分支、合并或推送。\n\
         改完不用提交，系统会核对改动并提交。结束时说明做了什么、验证了什么、没做什么。",
        role.duty()
    );
    // 项目里没有框架副本时就不带
    let core = std::fs::read_to_string(workdir.join("agent-playbook/core.md")).unwrap_or_default();
    let picked: Vec<String> = role.protocol_sections().iter().filter_map(|name| section(&core, name)).collect();
    if !picked.is_empty() {
        text.push_str("\n\n以下摘自 agent-playbook/core.md，全文需要时自己读：\n\n");
        text.push_str(&picked.join("\n\n"));
    }
    text
}

fn section(text: &str, name: &str) -> Option<String> {
    let start = text.find(&format!("\n## {name}\n"))? + 1;
    let end = text[start + 3..].find("\n## ").map(|i| start + 3 + i).unwrap_or(text.len());
    Some(text[start..end].trim().to_string())
}

/// 新会话的第一条消息：项目背景、本次需求与任务、相关文档路径，最后是指示。
pub fn first_message(workdir: &Path, requirement_file: Option<&Path>, task_line: Option<&str>, instruction: &str) -> String {
    let mut parts = Vec::new();
    let relative = requirement_file.map(|f| f.strip_prefix(workdir).unwrap_or(f).to_string_lossy().into_owned()).unwrap_or_default();
    for (title, path) in [
        ("项目目标与边界", "docs/范围.md"),
        ("公司工程规范", "rules/公司规范.md"),
        ("项目入口", "AGENTS.md"),
        ("本次需求", relative.as_str()),
    ] {
        if let Ok(content) = std::fs::read_to_string(workdir.join(path)) {
            parts.push(format!("# {title}（{path}）\n\n{}", content.trim()));
        }
    }
    if let Some(line) = task_line {
        parts.push(format!("# 本次任务\n\n{line}"));
    }
    let related = related_docs(workdir);
    if !related.is_empty() {
        parts.push(format!("# 相关文档（需要时自己读）\n\n{}", related.join("\n")));
    }
    parts.push(format!("# 这次要做的\n\n{}", instruction.trim()));
    parts.join("\n\n")
}

fn related_docs(workdir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for path in ["docs/技术地图.md", "docs/业务地图.md", "docs/踩坑记录.md", "docs/测试.md"] {
        if workdir.join(path).is_file() {
            found.push(path.to_string());
        }
    }
    for dir in ["docs/技术设计", "docs/用例", "docs/bug", "docs/决策记录"] {
        let Ok(entries) = std::fs::read_dir(workdir.join(dir)) else { continue };
        let mut names: Vec<String> = entries.filter_map(|e| e.ok()?.file_name().into_string().ok()).collect();
        names.sort();
        found.extend(names.into_iter().filter(|n| n.ends_with(".md")).map(|n| format!("{dir}/{n}")));
    }
    found
}
