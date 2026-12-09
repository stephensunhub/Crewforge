//! 规范页：本项目要遵守的约定、通用协议和门禁状态。只读，全部取主目录里已有的文件。

use crate::files;
use anyhow::Result;
use crewforge_store::app::Project;
use serde::Serialize;
use serde_json::Value;
use std::path::Path;

const GATES_FILE: &str = "quality-gates.json";
const PROTOCOL: &[&str] = &["agent-playbook/core.md", "agent-playbook/playbooks/standards.md"];
const GATES: &[(&str, &str)] = &[("unit", "单元测试"), ("arch", "架构检查"), ("guard", "规则守卫"), ("e2e", "端到端测试"), ("ci", "持续集成")];

#[derive(Debug, Clone, Serialize)]
pub struct Doc {
    pub path: String,
    /// "项目约定" 或 "通用协议"
    pub group: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Gate {
    pub name: String,
    pub label: String,
    /// 配置里写的状态；没写为空
    pub status: String,
    /// 待定的接入时机、不适用的原因，或已接入时运行的命令
    pub note: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Skip {
    pub path: String,
    pub reason: String,
    pub owner: String,
    pub until: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct View {
    /// 接入记录里写的框架版本；没写为空
    pub version: String,
    pub docs: Vec<Doc>,
    pub gates: Vec<Gate>,
    pub skips: Vec<Skip>,
    /// 门禁配置读不出来时的原因
    pub problem: String,
}

pub fn view(data_root: &Path, project: &Project) -> Result<View> {
    // 经目录页同一套读取：不跟符号链接走出仓库，过大或非文本不读
    let read = |path: &str| files::read(data_root, project, "", path).ok().filter(|c| c.note.is_empty()).map(|c| c.text);

    let mut rules: Vec<String> = std::fs::read_dir(project.path.join("rules"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| name.ends_with(".md"))
        .map(|name| format!("rules/{name}"))
        .collect();
    rules.sort();
    let conventions = std::iter::once("AGENTS.md".to_string()).chain(rules).map(|p| ("项目约定", p));
    let protocol = PROTOCOL.iter().map(|p| ("通用协议", p.to_string()));
    let docs = conventions
        .chain(protocol)
        .filter_map(|(group, path)| read(&path).map(|content| Doc { group: group.into(), content, path }))
        .collect();

    let version = read("docs/接入记录.md")
        .and_then(|text| text.lines().find_map(|l| l.strip_prefix("框架版本：").map(|v| v.trim().to_string())))
        .unwrap_or_default();

    let (config, problem) = match read(GATES_FILE).map(|text| serde_json::from_str::<Value>(&text)) {
        Some(Ok(config)) => (config, String::new()),
        Some(Err(e)) => (Value::Null, format!("{GATES_FILE} 不是合法的 JSON：{e}")),
        None => (Value::Null, format!("读不到 {GATES_FILE}")),
    };
    let field = |item: &Value, key: &str| item[key].as_str().unwrap_or_default().to_string();
    let gates = if problem.is_empty() {
        GATES
            .iter()
            .map(|(name, label)| {
                let gate = &config["gates"][*name];
                let status = field(gate, "status");
                let key = match status.as_str() {
                    "待定" => "due",
                    "不适用" => "reason",
                    _ => "command",
                };
                Gate { name: name.to_string(), label: label.to_string(), note: field(gate, key), status }
            })
            .collect()
    } else {
        Vec::new()
    };
    let skips = config["skips"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| Skip { path: field(s, "path"), reason: field(s, "reason"), owner: field(s, "owner"), until: field(s, "until") })
        .collect();

    Ok(View { version, docs, gates, skips, problem })
}
