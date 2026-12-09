//! 文档页要的内容：同一批 Markdown 的两种看法——原文和导图。
//!
//! 导图只是文档的一种视图，不另存数据：整个项目一张（业务 → 技术 → 需求 → 其他），单篇按它的结构成图。
//! 节点带着对应的原文片段，点开直接看。内容读主分支上的文件，需求状态取最新的（可能在需求分支上）。

use crate::{flow, maps};
use anyhow::Result;
use crewforge_store::app::{AppData, Project};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Node {
    pub label: String,
    /// 点开时显示的原文（Markdown）；没有就为空
    pub detail: String,
    /// 需要留意的情况（仓库里没有这个模块等）
    pub note: String,
    pub children: Vec<Node>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DocFile {
    /// 仓库内相对路径
    pub path: String,
    /// 目录里归在哪一组
    pub group: String,
    pub content: String,
    pub map: Node,
}

/// 还没并进主分支的总体设计：写在某个未完成需求的设计里，做完需求才写成 `docs/技术设计/总体设计.md`。
#[derive(Debug, Clone, Serialize)]
pub struct Draft {
    pub requirement: String,
    pub name: String,
    pub file: DocFile,
}

#[derive(Debug, Clone, Serialize)]
pub struct View {
    /// 整个项目的导图
    pub project: Node,
    pub files: Vec<DocFile>,
    /// 主分支上还没有总体设计时，未完成需求的设计里写着的总体设计草稿
    pub draft: Option<Draft>,
}

fn node(label: impl Into<String>, detail: impl Into<String>, children: Vec<Node>) -> Node {
    Node { label: label.into(), detail: detail.into(), note: String::new(), children }
}

/// 目录分组和排列顺序。
const GROUPS: &[(&str, &str)] = &[
    ("docs/范围.md", "范围"),
    ("docs/需求/", "需求"),
    ("docs/任务/", "任务"),
    ("docs/设计/", "需求设计"),
    (crewforge_store::maps::OVERALL, "总体设计"),
    ("docs/技术设计/", "现行设计"),
    ("docs/技术地图.md", "技术地图"),
    ("docs/业务地图.md", "业务地图"),
    ("docs/用例/", "用例"),
    ("docs/bug/", "bug"),
    ("docs/决策记录/", "决策记录"),
    ("docs/", "其他"),
    ("", "项目说明"),
];

fn group_of(path: &str) -> (usize, &'static str) {
    let found = GROUPS.iter().position(|(prefix, _)| path.starts_with(prefix)).unwrap_or(GROUPS.len() - 1);
    (found, GROUPS[found].1)
}

fn markdown_under(root: &Path, dir: &str, found: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(root.join(dir)) else { return };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else { continue };
        let path = format!("{dir}/{name}");
        // 不跟符号链接走出仓库
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => markdown_under(root, &path, found),
            Ok(kind) if kind.is_file() && name.ends_with(".md") => found.push(path),
            _ => {}
        }
    }
}

/// 代码块之外、按级别分出的标题：(级别, 标题, 这一节的原文)。
fn sections(content: &str) -> Vec<(usize, String, String)> {
    let lines: Vec<&str> = content.lines().collect();
    let mut fenced = false;
    let mut headings = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~") {
            fenced = !fenced;
        } else if !fenced {
            let level = line.chars().take_while(|c| *c == '#').count();
            if level > 0 && line[level..].starts_with(' ') {
                headings.push((i, level, line[level..].trim().to_string()));
            }
        }
    }
    headings
        .iter()
        .enumerate()
        .map(|(n, (start, level, title))| {
            let end = headings[n + 1..].iter().find(|(_, l, _)| l <= level).map_or(lines.len(), |(i, _, _)| *i);
            (*level, title.clone(), lines[*start..end].join("\n"))
        })
        .collect()
}

/// 按标题层级成图。一级标题当作文档名，不单独成节点。
fn outline(content: &str) -> Vec<Node> {
    fn build(items: &[(usize, String, String)]) -> Vec<Node> {
        let mut nodes = Vec::new();
        let mut i = 0;
        while i < items.len() {
            let (level, title, text) = &items[i];
            let end = items[i + 1..].iter().position(|(l, _, _)| l <= level).map_or(items.len(), |p| i + 1 + p);
            nodes.push(node(title, text, build(&items[i + 1..end])));
            i = end;
        }
        nodes
    }
    let items: Vec<_> = sections(content).into_iter().filter(|(level, _, _)| *level > 1).collect();
    build(&items)
}

fn title_of(path: &str, content: &str) -> String {
    sections(content)
        .into_iter()
        .find(|(level, _, _)| *level == 1)
        .map(|(_, title, _)| title)
        .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path).trim_end_matches(".md").to_string())
}

/// 业务功能树：功能节点下接它链到的用例。
fn features(nodes: &[crewforge_store::maps::Node], files: &[(String, String)]) -> Vec<Node> {
    nodes
        .iter()
        .map(|n| {
            let mut children = features(&n.children, files);
            let linked = format!("docs/{}", n.cases);
            let content = files.iter().find(|(p, _)| *p == linked).map(|(_, c)| c.as_str());
            if let Some(content) = content {
                children.extend(cases_in(content));
            }
            let mut feature = node(&n.name, content.unwrap_or_default(), children);
            if !n.cases.is_empty() && content.is_none() {
                feature.note = "链到的用例文件不存在".into();
            }
            feature
        })
        .collect()
}

fn cases_in(content: &str) -> Vec<Node> {
    sections(content).into_iter().filter(|(_, title, _)| title.starts_with("C-")).map(|(_, title, text)| node(title, text, Vec::new())).collect()
}

fn modules(tech: &maps::View) -> Vec<Node> {
    tech.tech
        .parsed
        .modules
        .iter()
        .map(|m| {
            let or_none = |s: String| if s.is_empty() { "—".to_string() } else { s };
            let detail = format!("**{}**\n\n负责：{}\n\n不负责：{}\n\n允许依赖：{}", m.path, m.duty, or_none(m.excludes.clone()), or_none(m.depends.join("、")));
            let mut module = node(&m.path, detail, Vec::new());
            if tech.missing.iter().any(|x| x.path == m.path) {
                module.note = "仓库里没有".into();
            }
            module
        })
        .collect()
}

/// 一篇文档按标题层级成图（需求页里看分支上的设计和用例时用）。
pub fn doc_map(path: &str, content: &str) -> Node {
    node(title_of(path, content), content, outline(content))
}

/// 未完成的需求里，设计文档中“## 总体设计”一节（含下面的小节）。取编号最小的一个。
fn overall_draft(app: &AppData, project: &Project) -> Result<Option<Draft>> {
    let manager = crewforge_engine::workspace::WorkspaceManager::new(app.root());
    for r in flow::list(app.root(), project)? {
        if flow::finished(&r.status) {
            continue;
        }
        let worktree = manager.worktree_path(&project.path, &r.id);
        if !worktree.join(".git").exists() {
            continue;
        }
        let mut designs = Vec::new();
        markdown_under(&worktree, "docs/设计", &mut designs);
        designs.sort();
        let prefix = format!("docs/设计/{}-", r.id);
        for path in designs.into_iter().filter(|p| p.starts_with(&prefix)) {
            let Ok(content) = std::fs::read_to_string(worktree.join(&path)) else { continue };
            let Some((_, title, text)) = sections(&content).into_iter().find(|(level, title, _)| *level == 2 && title.starts_with("总体设计")) else { continue };
            let children = outline(&text).into_iter().next().map(|n| n.children).unwrap_or_default();
            let file = DocFile { path, group: "总体设计草稿".into(), content: text.clone(), map: node(title, text, children) };
            return Ok(Some(Draft { requirement: r.id.clone(), name: r.name.clone(), file }));
        }
    }
    Ok(None)
}

pub async fn view(app: &AppData, project: &Project) -> Result<View> {
    let root = &project.path;
    let mut paths = Vec::new();
    markdown_under(root, "docs", &mut paths);
    paths.extend(["AGENTS.md", "README.md"].iter().filter(|p| root.join(p).is_file()).map(|p| p.to_string()));
    paths.sort_by(|a, b| group_of(a).0.cmp(&group_of(b).0).then(a.cmp(b)));
    let contents: Vec<(String, String)> = paths.into_iter().filter_map(|p| std::fs::read_to_string(root.join(&p)).ok().map(|c| (p, c))).collect();

    let scan = maps::view(project).await?;
    let in_group = |name: &str| -> Vec<&(String, String)> { contents.iter().filter(|(p, _)| group_of(p).1 == name).collect() };
    let as_files = |name: &str| -> Vec<Node> { in_group(name).iter().map(|(p, c)| node(title_of(p, c), c, outline(c))).collect() };
    let branch = |label: &str, children: Vec<Node>| (!children.is_empty()).then(|| node(label, "", children));

    // 业务：地图认得出时按功能树，否则直接列用例文件
    let business = if scan.business.parsed.nodes.is_empty() {
        in_group("用例").iter().map(|(p, c)| node(title_of(p, c), c, cases_in(c))).collect()
    } else {
        features(&scan.business.parsed.nodes, &contents)
    };
    let mut technical: Vec<Node> = branch("总体设计", as_files("总体设计")).into_iter().collect();
    technical.extend(branch("模块", modules(&scan)));
    technical.extend(branch("设计", as_files("现行设计")));
    if !scan.unlisted.is_empty() {
        let mut extra = node("没登记的代码", "", scan.unlisted.iter().map(|f| node(f, "", Vec::new())).collect());
        extra.note = "技术地图里没有模块覆盖它们".into();
        technical.push(extra);
    }
    let requirements = flow::list(app.root(), project)?
        .into_iter()
        .map(|r| {
            let prefix = format!("docs/需求/{}-", r.id);
            let detail = contents.iter().find(|(p, _)| p.starts_with(&prefix)).map(|(_, c)| c.as_str()).unwrap_or_default();
            let tasks = crewforge_store::repo::Repo::open(root)?.tasks(&r.id)?;
            let children = tasks.into_iter().map(|t| node(format!("{} {}", t.id, t.title), "", Vec::new())).collect();
            Ok(node(format!("{} {} · {}", r.id, r.name, r.status), detail, children))
        })
        .collect::<Result<Vec<_>>>()?;

    let branches = [branch("业务", business), branch("技术", technical), branch("需求", requirements), branch("决策记录", as_files("决策记录")), branch("bug", as_files("bug"))];
    let project_map = node(&project.name, "", branches.into_iter().flatten().collect());

    let files = contents
        .iter()
        .map(|(path, content)| {
            // 两张地图按它们自己的结构，其他文档按标题
            let children = if path == crewforge_store::maps::BUSINESS && !scan.business.parsed.nodes.is_empty() {
                features(&scan.business.parsed.nodes, &contents)
            } else if path == crewforge_store::maps::TECH && !scan.tech.parsed.modules.is_empty() {
                modules(&scan)
            } else {
                outline(content)
            };
            DocFile { path: path.clone(), group: group_of(path).1.into(), content: content.clone(), map: node(title_of(path, content), content, children) }
        })
        .collect();
    let draft = if project.path.join(crewforge_store::maps::OVERALL).is_file() { None } else { overall_draft(app, project)? };
    Ok(View { project: project_map, files, draft })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_become_a_tree_and_code_blocks_are_ignored() {
        let text = "# 退款\n\n前言\n\n## 规则\n甲\n```\n## 这不是标题\n```\n### 超期\n乙\n## 其他\n丙\n";
        let nodes = outline(text);
        assert_eq!(nodes.iter().map(|n| n.label.as_str()).collect::<Vec<_>>(), ["规则", "其他"]);
        assert_eq!(nodes[0].children[0].label, "超期");
        assert!(nodes[0].detail.contains("这不是标题") && nodes[0].detail.contains("乙") && !nodes[0].detail.contains("丙"), "{}", nodes[0].detail);
        assert_eq!(title_of("docs/a.md", text), "退款");
        assert_eq!(title_of("docs/无标题.md", "正文"), "无标题");
    }
}
