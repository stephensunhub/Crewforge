//! 三个角色：职责说明、能改哪些文件、用哪个引擎和模型。

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Architect,
    Tester,
    Developer,
}

/// 一个改动文件对某个角色来说是什么性质。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Allowed,
    /// 检查脚本、门禁配置、对应关系、规则：可以提交，但要单独列给人看
    NeedsReview,
    /// 不该这个角色改：本次不提交
    Forbidden,
}

impl Role {
    pub const ALL: [Role; 3] = [Role::Architect, Role::Tester, Role::Developer];

    /// 配置和事件里用的键。
    pub fn key(self) -> &'static str {
        match self {
            Role::Architect => "architect",
            Role::Tester => "tester",
            Role::Developer => "developer",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Role::Architect => "架构师",
            Role::Tester => "测试",
            Role::Developer => "开发",
        }
    }

    pub fn parse(text: &str) -> Result<Self> {
        Role::ALL
            .into_iter()
            .find(|r| r.key() == text || r.name() == text)
            .with_context(|| format!("没有这个角色：{text}（架构师、测试、开发）"))
    }

    pub fn duty(self) -> &'static str {
        match self {
            Role::Architect => "你是架构师兼项目组长：整理需求，写每个需求的设计（docs/设计/），维护现行设计（docs/技术设计/）、技术地图和业务地图，拆任务。\n需求文件只写业务目标、范围和验收标准，技术内容写进设计。只改文档；不写代码和测试，不改 docs/用例/ 和 docs/bug/。",
            Role::Tester => "你是测试：按需求和设计写和改 docs/用例/ 里的用例、写自动测试、记 bug。\n只改 docs/用例/、docs/bug/ 和测试文件；不改实现代码和其他文档。写不出用例的地方说明原因。\n用例格式固定：标题 `## C-功能-001 名称`，紧接着的下一行 `类型：集成　验证：自动　需求：001`（类型是集成或单元，验证是自动或人工），然后才是正文。\n项目根目录有 integration-tests.json 时，集成用例要知道在哪个端测：它的 cases 里没有这个业务功能，或这条和默认的不同，就在“需求”前面加一项 `端：端的名字`（多个用顿号分开，名字照 surfaces 里的写）。",
            Role::Developer => "你是开发：按设计和用例实现，让测试通过，同时更新受影响的文档。\n不改 docs/用例/、docs/bug/ 和测试文件。认为测试或用例有误时说明理由，不要自己改。",
        }
    }

    /// core.md 里每次随会话带上的章节，其余让它按需自己读。
    pub fn protocol_sections(self) -> &'static [&'static str] {
        match self {
            Role::Developer => &["任务边界", "修复升级", "诚实与验证", "权威与冲突", "知识同步检查"],
            _ => &["任务边界", "诚实与验证", "权威与冲突", "知识同步检查"],
        }
    }

    /// path 是仓库内的相对路径。
    pub fn access(self, path: &str) -> Access {
        let cases_or_bugs = path.starts_with("docs/用例/") || path.starts_with("docs/bug/");
        let test = is_test(path);
        let allowed = match self {
            Role::Architect => !cases_or_bugs && !test && (path.ends_with(".md") || path.starts_with("docs/")),
            Role::Tester => cases_or_bugs || test,
            Role::Developer => !cases_or_bugs && !test,
        };
        if is_protected(path) {
            Access::NeedsReview
        } else if allowed {
            Access::Allowed
        } else {
            Access::Forbidden
        }
    }
}

pub(crate) fn is_protected(path: &str) -> bool {
    // 各环境的集成测试清单决定 AI 能访问哪里
    (path.starts_with("integration-tests.") && path.ends_with(".json") && !path.contains('/')) || matches!(path, "unit-tests.json" | "integration-tests.json" | "dev-service.json" | "dev-mobile.json" | "knowledge-map.json" | "knowledge-baseline.json" | "links-baseline.json" | "quality-gates.json")
        || ["agent-playbook/", "scripts/", ".githooks/", ".github/", "rules/"].iter().any(|p| path.starts_with(p))
}

/// 和 agent-playbook 的 guard.py 认测试文件的方式大体一致（按目录和文件名）。
pub(crate) fn is_test(path: &str) -> bool {
    if path.ends_with(".md") {
        return false;
    }
    let mut parts: Vec<&str> = path.split('/').collect();
    let file = parts.pop().unwrap_or("");
    let stem = file.rsplit_once('.').map(|(s, _)| s).unwrap_or(file);
    parts.iter().any(|d| matches!(*d, "test" | "tests" | "e2e" | "integration_test"))
        || stem.ends_with("_test")
        || stem.ends_with("Test")
        || stem.ends_with("Tests")
        || stem.ends_with(".test")
        || stem.ends_with(".spec")
        || (file.starts_with("test_") && file.ends_with(".py"))
}

/// 能选的执行引擎。
pub(crate) const ENGINES: [&str; 4] = ["claude", "copilot", "codex", "antigravity"];

/// 角色用什么执行；应用数据目录的 roles.toml，没写的用默认。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RoleConfig {
    /// claude、copilot、codex 或 antigravity
    pub engine: String,
    /// 空表示不指定，由 CLI 决定
    pub model: String,
    /// CLI 可执行文件，空表示按引擎名从 PATH 找
    pub program: String,
}

impl Default for RoleConfig {
    fn default() -> Self {
        Self { engine: "claude".into(), model: String::new(), program: String::new() }
    }
}

pub fn load_config(data_root: &Path, role: Role) -> Result<RoleConfig> {
    let path = data_root.join("roles.toml");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(RoleConfig::default()),
        Err(e) => return Err(e).with_context(|| format!("无法读取 {}", path.display())),
    };
    let mut all: std::collections::HashMap<String, RoleConfig> =
        toml::from_str(&text).with_context(|| format!("{} 格式有误", path.display()))?;
    if let Some(unknown) = all.keys().find(|k| !Role::ALL.iter().any(|r| r.key() == k.as_str())) {
        bail!("{} 里有不认识的角色：{unknown}", path.display());
    }
    let config = all.remove(role.key()).unwrap_or_default();
    if !ENGINES.contains(&config.engine.as_str()) {
        bail!("{} 的 engine 只能是 {}", role.key(), ENGINES.join("、"));
    }
    Ok(config)
}

/// 设置某个角色用的引擎和模型，保留其他项。
pub fn save_config(data_root: &Path, role: Role, engine: &str, model: &str) -> Result<()> {
    if !ENGINES.contains(&engine) {
        bail!("引擎只能是 {}", ENGINES.join("、"));
    }
    let mut all = std::collections::BTreeMap::new();
    for r in Role::ALL {
        let mut config = load_config(data_root, r)?;
        if r == role {
            config.engine = engine.into();
            config.model = model.trim().into();
        }
        all.insert(r.key(), config);
    }
    std::fs::create_dir_all(data_root)?;
    let tmp = data_root.join("roles.toml.tmp");
    std::fs::write(&tmp, toml::to_string_pretty(&all)?)?;
    std::fs::rename(&tmp, data_root.join("roles.toml")).context("无法写入 roles.toml")
}

#[cfg(test)]
mod tests {
    use super::*;
    use Access::*;

    #[test]
    fn each_role_writes_only_its_own_files() {
        let table = [
            // 路径, 架构师, 测试, 开发
            ("docs/技术设计/退款.md", Allowed, Forbidden, Allowed),
            ("AGENTS.md", Allowed, Forbidden, Allowed),
            ("docs/用例/退款.md", Forbidden, Allowed, Forbidden),
            ("docs/bug/B001-x.md", Forbidden, Allowed, Forbidden),
            ("tests/test_refund.py", Forbidden, Allowed, Forbidden),
            ("src/a/refund_test.go", Forbidden, Allowed, Forbidden),
            ("ui/a.test.ts", Forbidden, Allowed, Forbidden),
            ("src/refund.py", Forbidden, Forbidden, Allowed),
            ("src/latest.py", Forbidden, Forbidden, Allowed),
            ("quality-gates.json", NeedsReview, NeedsReview, NeedsReview),
            ("scripts/check", NeedsReview, NeedsReview, NeedsReview),
        ];
        for (path, a, t, d) in table {
            let got = Role::ALL.map(|r| r.access(path));
            assert_eq!(got, [a, t, d], "{path}");
        }
    }
}
