//! 地图页要的内容：主分支上的两张地图、链到的用例，以及技术地图和代码对不对得上。

use crate::role;
use crate::session::git;
use anyhow::Result;
use crewforge_store::app::Project;
use crewforge_store::maps::{self, Business, Module, Tech};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;

/// 和 agent-playbook 的 check_knowledge.py 认代码文件的扩展名一致。
const CODE: &[&str] = &[
    "rs", "java", "kt", "kts", "scala", "go", "py", "rb", "php", "cs", "c", "h", "cc", "cpp", "hpp", "m", "mm", "swift", "dart", "ts", "tsx",
    "js", "jsx", "mjs", "cjs", "vue", "svelte", "sql", "proto",
];

#[derive(Debug, Clone, Serialize)]
pub struct MapView<T> {
    /// 地图原文；还没写时为空
    pub raw: String,
    /// 认出来的结构；认不出或没写时为空
    pub parsed: T,
    pub problem: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct View {
    pub tech: MapView<Tech>,
    pub business: MapView<Business>,
    /// 业务地图链到的用例文件（相对 docs/）和内容
    pub cases: BTreeMap<String, String>,
    /// 技术地图写了、仓库里没有的模块
    pub missing: Vec<Module>,
    /// 有代码但没有任何模块覆盖的文件（不含测试和检查脚本）
    pub unlisted: Vec<String>,
}

fn load<T: Default>(root: &Path, path: &str, parse: impl Fn(&str) -> std::result::Result<T, String>) -> MapView<T> {
    let raw = std::fs::read_to_string(root.join(path)).unwrap_or_default();
    if raw.trim().is_empty() {
        return MapView { raw: String::new(), parsed: T::default(), problem: String::new() };
    }
    match parse(&raw) {
        Ok(parsed) => MapView { raw, parsed, problem: String::new() },
        Err(problem) => MapView { raw, parsed: T::default(), problem },
    }
}

pub async fn view(project: &Project) -> Result<View> {
    let root = &project.path;
    let tech = load(root, maps::TECH, maps::parse_tech);
    let business = load(root, maps::BUSINESS, maps::parse_business);

    let mut cases = BTreeMap::new();
    let mut pending: Vec<&maps::Node> = business.parsed.nodes.iter().collect();
    while let Some(node) = pending.pop() {
        pending.extend(&node.children);
        // 只读 docs/ 里面的文件
        if !node.cases.is_empty() && !node.cases.contains("..") && !node.cases.starts_with('/') {
            let content = std::fs::read_to_string(root.join("docs").join(&node.cases)).unwrap_or_else(|_| "（文件不存在）".into());
            cases.insert(node.cases.clone(), content);
        }
    }

    let modules = &tech.parsed.modules;
    let missing = modules.iter().filter(|m| !root.join(&m.path).exists()).cloned().collect();
    // 没有认出模块时不报“没登记”，否则所有文件都会列出来
    let mut unlisted = Vec::new();
    if !modules.is_empty() {
        let covered = |file: &str| modules.iter().any(|m| file == m.path || file.strip_prefix(&m.path).is_some_and(|rest| rest.starts_with('/')));
        unlisted = git(root, &["ls-files"])
            .await?
            .lines()
            .filter(|f| Path::new(f).extension().and_then(|e| e.to_str()).is_some_and(|e| CODE.contains(&e)))
            .filter(|f| !f.starts_with("agent-playbook/") && !f.starts_with("scripts/") && !role::is_test(f) && !covered(f))
            .map(str::to_string)
            .collect();
    }
    Ok(View { tech, business, cases, missing, unlisted })
}
