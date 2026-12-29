//! 新项目的目录模板：入口文件、agent-playbook 副本、检查脚本，然后 `git init` 并提交。
//! 只处理新项目；目录非空时拒绝（已有的目录走 studio 的 `import.rs`）。

use crate::files;
use anyhow::{Context, Result, bail};
use std::path::Path;
use std::process::Command;

/// 内置副本的版本，要和 templates/agent-playbook/CHANGELOG.md 最新一节一致。
pub const PLAYBOOK_VERSION: &str = "0.18";

/// 内置的框架副本：(项目里的路径, 内容)。升级老项目时用。
pub fn playbook_files() -> &'static [(&'static str, &'static str)] {
    PLAYBOOK
}

/// 老项目升级时补进入口文档“硬约定”的约定：(判断是否已有的标记, 要补的一行)。和新项目模板里的写法一致。
pub fn entry_bullets() -> Vec<(&'static str, String)> {
    let entry = include_str!("../templates/project/入口.md");
    let overall = entry.lines().find(|l| l.starts_with("- 总体设计 docs/技术设计/总体设计.md")).unwrap_or_default().to_string();
    vec![
        ("总体设计.md", overall),
        ("docs/设计/", "- 每个需求只有一份设计，放 docs/设计/ 下与需求同名；docs/技术设计/ 是按主题维护的现行设计，做完需求才并入（总体设计除外）。".to_string()),
    ]
}

macro_rules! playbook {
    ($($path:literal),* $(,)?) => {
        &[$((concat!("agent-playbook/", $path), include_str!(concat!("../templates/agent-playbook/", $path)))),*]
    };
}

const PLAYBOOK: &[(&str, &str)] = playbook![
    "core.md",
    "templates.md",
    "README.md",
    "CHANGELOG.md",
    "playbooks/onboard.md",
    "playbooks/standards.md",
    "playbooks/alignment.md",
    "playbooks/maintain.md",
    "playbooks/evolve.md",
    "playbooks/spec.md",
    "scripts/check_knowledge.py",
    "scripts/guard.py",
    "scripts/check_gates.py",
    "scripts/check_links.py",
    "scripts/check_unit_gate.py",
    "scripts/test_check_knowledge.py",
    "scripts/test_quality_gates.py",
    "scripts/test_spec_checks.py",
];

macro_rules! template {
    ($path:literal, $source:literal) => {
        ($path, include_str!(concat!("../templates/project/", $source)))
    };
}

/// (项目里的路径, 内容)。模板源文件改了名，避免本仓库的工具把它们当成自己的配置。
const PROJECT: &[(&str, &str)] = &[
    template!("AGENTS.md", "入口.md"),
    template!("CLAUDE.md", "claude入口.md"),
    template!("README.md", "说明.md"),
    template!("docs/范围.md", "范围.md"),
    template!("docs/接入记录.md", "接入记录.md"),
    template!("knowledge-map.json", "knowledge-map.json"),
    template!("quality-gates.json", "quality-gates.json"),
    template!(".gitignore", "gitignore"),
];

const EXECUTABLES: &[(&str, &str)] = &[
    template!("scripts/check", "check"),
    template!("scripts/verify", "verify"),
    template!("scripts/e2e", "e2e"),
    template!(".githooks/commit-msg", "commit-msg"),
];

pub(crate) struct Spec<'a> {
    pub name: &'a str,
    pub description: &'a str,
    /// 边界（做什么、不做什么）；空的写“待补充”
    pub scope: &'a str,
    pub standards: &'a str,
}

impl Spec<'_> {
    /// 把项目的资料填进模板。
    fn render(&self, template: &str) -> String {
        // 不是每种工具都会自动加载 rules/，所以入口里要提到
        let standards = if self.standards.trim().is_empty() { "" } else { "公司工程规范见 [rules/公司规范.md](rules/公司规范.md)，同样要遵守。\n" };
        template
            .replace("{{公司规范}}", standards)
            .replace("{{框架版本}}", PLAYBOOK_VERSION)
            .replace("{{项目名}}", self.name)
            .replace("{{目标}}", if self.description.is_empty() { "待补充" } else { self.description })
            .replace("{{边界}}", if self.scope.is_empty() { "做：待补充\n\n不做：待补充" } else { self.scope })
    }
}

/// 与 check_knowledge.py 对 rules/ 的预算一致。
pub(crate) fn check_standards_budget(text: &str) -> Result<()> {
    let lines = text.lines().count();
    let chars = text.chars().count();
    let longest = text.lines().map(|l| l.chars().count()).max().unwrap_or(0);
    if lines > 100 || chars > 5000 || longest > 500 {
        bail!("公司工程规范超出规则文件预算（最多 100 行、5000 字符、单行 500 字符），现在是 {lines} 行、{chars} 字符、最长行 {longest}");
    }
    Ok(())
}

pub(crate) fn create(root: &Path, spec: &Spec) -> Result<()> {
    if root.exists() && std::fs::read_dir(root).with_context(|| format!("无法读取 {}", root.display()))?.next().is_some() {
        bail!("目录不为空：{}。这里只建新项目。", root.display());
    }
    // 缺少 git 时在写文件之前就失败
    Command::new("git").arg("--version").output().context("没有找到 git")?;

    for (path, content) in PROJECT.iter().chain(EXECUTABLES).chain(PLAYBOOK) {
        // 框架副本原样复制，不做替换
        let content = if path.starts_with("agent-playbook/") {
            (*content).to_string()
        } else {
            spec.render(content)
        };
        files::write_atomic(&root.join(path), &content)?;
    }
    for (path, _) in EXECUTABLES {
        make_executable(&root.join(path))?;
    }
    if !spec.standards.trim().is_empty() {
        files::write_atomic(&root.join("rules/公司规范.md"), spec.standards)?;
        link_rules(root)?;
    }

    git(root, &["init", "-q", "-b", "main"])?;
    git(root, &["add", "-A"])?;
    git(
        root,
        &[
            "-c", "user.name=Crewforge", "-c", "user.email=crewforge@crewforge.local", "-c", "commit.gpgsign=false",
            "commit", "-q", "-m", "建立项目",
        ],
    )?;
    // 首次提交之后再启用，之后的提交都过规则守卫
    git(root, &["config", "core.hooksPath", ".githooks"])
}

/// 给已有的仓库放框架文件的结果。
pub struct Adopted {
    /// 新写的文件
    pub added: Vec<String>,
    /// 仓库原来就有、没有覆盖的：(路径, 模板里对应的内容)
    pub kept: Vec<(String, String)>,
}

/// 给已有的仓库补上框架文件：框架副本换成内置版本，其他的只补缺，不覆盖。不提交。
/// `hook`：放不放框架的提交检查（仓库有自己的 hook 时不放）。
pub fn adopt(root: &Path, name: &str, description: &str, scope: &str, standards: &str, hook: bool) -> Result<Adopted> {
    let spec = Spec { name, description, scope, standards };
    let exists = |path: &str| std::fs::symlink_metadata(root.join(path)).is_ok();
    if !standards.trim().is_empty() && std::fs::read_to_string(root.join("rules/公司规范.md")).is_ok_and(|old| old != standards) {
        bail!("仓库里已经有 rules/公司规范.md，内容和公司工程规范不一样。先决定用哪一份，改成一致后再接入");
    }
    let mut out = Adopted { added: Vec::new(), kept: Vec::new() };
    for (path, content) in PLAYBOOK {
        files::write_atomic(&root.join(path), content)?;
        out.added.push(path.to_string());
    }
    for (path, content) in PROJECT.iter().chain(EXECUTABLES) {
        let content = spec.render(content);
        match *path {
            // 没有 README 的不替它建
            "README.md" => {}
            ".githooks/commit-msg" if !hook => {}
            ".gitignore" => {
                // 按字节接在后面：原来的可能不是 UTF-8（比如 GBK 写的注释），不能当成空的盖掉
                let mut all = match std::fs::read(root.join(path)) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                    old => old.with_context(|| format!("无法读取 {path}"))?,
                };
                let old = String::from_utf8_lossy(&all).into_owned();
                let missing: Vec<&str> = content.lines().filter(|l| !old.lines().any(|o| o.trim() == *l)).collect();
                if !missing.is_empty() {
                    if !all.is_empty() && !all.ends_with(b"\n") {
                        all.push(b'\n');
                    }
                    all.extend_from_slice(format!("{}\n", missing.join("\n")).as_bytes());
                    files::write_atomic(&root.join(path), &all)?;
                    out.added.push(path.to_string());
                }
            }
            _ if exists(path) => out.kept.push((path.to_string(), content)),
            _ => {
                files::write_atomic(&root.join(path), &content)?;
                if EXECUTABLES.iter().any(|(p, _)| p == path) {
                    make_executable(&root.join(path))?;
                }
                out.added.push(path.to_string());
            }
        }
    }
    if !standards.trim().is_empty() {
        files::write_atomic(&root.join("rules/公司规范.md"), standards)?;
        out.added.push("rules/公司规范.md".into());
        if !exists(".claude/rules") {
            link_rules(root)?;
        }
    }
    Ok(out)
}

fn git(root: &Path, args: &[&str]) -> Result<()> {
    let out = Command::new("git").current_dir(root).args(args).output().context("无法运行 git")?;
    if !out.status.success() {
        bail!("git {} 失败：{}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

#[cfg(not(unix))]
fn make_executable(_: &Path) -> Result<()> {
    Ok(())
}

/// 给直接用 Claude Code 的人：.claude/rules 指向 rules/。
#[cfg(unix)]
fn link_rules(root: &Path) -> Result<()> {
    std::fs::create_dir_all(root.join(".claude"))?;
    std::os::unix::fs::symlink("../rules", root.join(".claude/rules"))?;
    Ok(())
}

#[cfg(not(unix))]
fn link_rules(_: &Path) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrade_bullets_come_from_the_new_project_template() {
        let bullets = entry_bullets();
        assert!(bullets[0].1.starts_with("- 总体设计 docs/技术设计/总体设计.md") && bullets[0].1.contains("架构会话"), "{:?}", bullets[0]);
        assert!(include_str!("../templates/project/入口.md").contains("每个需求只有一份设计，放 docs/设计/ 下与需求同名"), "模板里的写法变了，要同步升级用的那一条");
    }

    #[test]
    fn playbook_version_matches_changelog() {
        let changelog = PLAYBOOK.iter().find(|(p, _)| p.ends_with("CHANGELOG.md")).unwrap().1;
        let latest = changelog.lines().find(|l| l.starts_with("## ")).unwrap();
        assert!(latest.starts_with(&format!("## {PLAYBOOK_VERSION} ")), "{latest}");
    }
}
