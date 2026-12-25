//! 导入的项目里原来就有的用例文档：找出还没迁到 `docs/用例/` 的，在用例页列出来，由人点了预填迁移需求。
//!
//! 只对导入进来的项目找；新项目的用例在做需求时写。找法是猜：路径里带“用例”之类的字样，并且里面有带编号的条目。
//! 认不全也可能认错，所以只作建议。迁完后旧文件只剩一个链接，没有编号了，自然不再列出。

use anyhow::Result;
use crewforge_store::app::{AppData, Project};
use crewforge_store::repo::Repo;
use serde::Serialize;
use std::process::Command;

/// 这些目录里的不算：已经是 Crewforge 的文档，或框架副本。
const OWN: &[&str] = &["docs/用例/", "docs/需求/", "docs/任务/", "docs/bug/", "agent-playbook/"];
/// 目录名是这些的是过时材料。
const ARCHIVED: &[&str] = &["归档", "archive", "archived"];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Legacy {
    pub path: String,
    /// 迁过去后的文件名（不含扩展名）
    pub name: String,
    pub count: usize,
    pub first: String,
    pub last: String,
    /// 已经有没做完的迁移需求时，它的编号
    pub requirement: String,
}

pub fn find(app: &AppData, project: &Project) -> Result<Vec<Legacy>> {
    if !crate::import::imported(app, project)? {
        return Ok(Vec::new());
    }
    let out = Command::new("git").arg("-C").arg(&project.path).args(["-c", "core.quotepath=false", "ls-files", "--", "*.md"]).output()?;
    let requirements = Repo::open(&project.path)?.requirements().unwrap_or_default();
    let statuses = crate::flow::list(app.root(), project).unwrap_or_default();
    // 需求自己的设计和需求同名（docs/设计/001-迁移用例：撮合规则.md），里面常有编号对照表，不是用例；
    // 导入前就在 docs/设计/ 下的旧文档照样看
    let own_design = |path: &str| path.strip_prefix("docs/设计/").is_some_and(|name| requirements.iter().any(|r| r.path.file_name().is_some_and(|f| f.to_string_lossy() == name)));
    let mut found = Vec::new();
    for path in String::from_utf8_lossy(&out.stdout).lines().filter(|p| looks_like_cases(p) && !own_design(p)) {
        // 主目录里可能刚删掉、还没提交
        let Ok(text) = std::fs::read_to_string(project.path.join(path)) else { continue };
        let ids = ids(&text);
        let (Some(first), Some(last)) = (ids.first(), ids.last()) else { continue };
        let requirement = requirements
            .iter()
            .find(|r| r.goal.contains(path) && !statuses.iter().any(|s| s.id == r.id && crate::flow::finished(&s.status)))
            .map(|r| r.id.clone())
            .unwrap_or_default();
        found.push(Legacy { path: path.into(), name: name_of(path), count: ids.len(), first: first.clone(), last: last.clone(), requirement });
    }
    Ok(found)
}

fn looks_like_cases(path: &str) -> bool {
    let lower = path.to_lowercase();
    !OWN.iter().any(|d| path.starts_with(d))
        && !lower.split('/').any(|part| ARCHIVED.contains(&part))
        // 路径里带日期的是某一次测试的记录，不是现行的用例
        && !path.split('/').any(dated)
        && (lower.contains("用例") || ["test-case", "test_case", "testcase"].iter().any(|k| lower.contains(k)))
}

/// 以日期开头：2026-11-16-全功能测试
fn dated(part: &str) -> bool {
    let b = part.as_bytes();
    b.len() >= 10 && b[..10].iter().enumerate().all(|(i, c)| if i == 4 || i == 7 { *c == b'-' } else { c.is_ascii_digit() })
}

/// 里面定义的条目编号，按出现先后：表格第一格，或标题开头，如 `| MA-01 |`、`### AU-3 登录`。正文里提到的不算。
fn ids(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let start = if let Some(row) = line.strip_prefix('|') {
            row.split('|').next().unwrap_or_default()
        } else if line.starts_with("##") {
            line.trim_start_matches('#')
        } else {
            continue;
        };
        let id = start.split_whitespace().next().unwrap_or_default().trim_matches(['`', '*', '[', ']', ':', '：', '.']);
        if is_id(id) && !found.iter().any(|f| f == id) {
            found.push(id.into());
        }
    }
    found
}

/// 字母开头、短横线后面是数字：MA-01、TC-LOGIN-003。日期（2026-11-21）不算。
fn is_id(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic())
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && text.rsplit_once('-').is_some_and(|(_, n)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

/// `…/03-撮合规则.md` → 撮合规则
fn name_of(path: &str) -> String {
    let stem = path.rsplit('/').next().unwrap_or(path).trim_end_matches(".md");
    let short = stem.trim_start_matches(|c: char| c.is_ascii_digit()).trim_start_matches(['-', '_', '.', ' ']);
    if short.is_empty() { stem } else { short }.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defined_ids_are_found_and_mentions_are_not() {
        let text = "# 撮合\n见 `MA-99`\n| 编号 | 标题 |\n|---|---|\n| MA-01 | 时间优先，见 MA-02 |\n| `MA-02` | 价格优先 |\n| MA-02 | 重复 |\n| 2026-11-21 | 建立 |\n### AU-3 登录\n";
        assert_eq!(ids(text), ["MA-01", "MA-02", "AU-3"]);
        assert!(ids("已迁到 [撮合规则](../用例/撮合规则.md)\n").is_empty(), "迁完只剩链接");
    }

    #[test]
    fn only_case_documents_outside_crewforges_own_folders_count() {
        assert!(looks_like_cases("docs/测试/用例/03-撮合规则.md") && looks_like_cases("qa/Test-Cases/login.md"));
        for path in ["docs/用例/撮合规则.md", "docs/归档/用例/旧.md", "docs/设计/架构.md", "agent-playbook/用例.md", "docs/回归/2026-11-16-全功能测试/测试用例.md"] {
            assert!(!looks_like_cases(path), "{path}");
        }
        assert_eq!((name_of("a/03-撮合规则.md"), name_of("a/login.md"), name_of("a/01.md")), ("撮合规则".into(), "login".into(), "01".into()));
    }
}
