//! 应用设置：数据目录里的 settings.toml，可手改。每次执行时重新读取。

use crate::files;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Model {
    /// claude 或 copilot
    pub provider: String,
    /// 传给 CLI 的 --model
    pub model_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub note: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub builtin: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 同时运行的会话数
    pub concurrency: u32,
    /// 连续这么多分钟没有任何输出就终止，0 表示不限
    pub silence_minutes: u32,
    pub keep_awake: bool,
    /// 手动暂停：不开始新的执行
    pub paused: bool,
    /// 订阅额度用到这个百分比后不开始新的执行，0 表示不限
    pub pause_at_percent: u32,
    /// 沙箱网络白名单里自己加的域名
    pub sandbox_domains: Vec<String>,
    pub copilot_program: String,
    pub disabled_engines: Vec<String>,
    /// 让 AI 测试时人选了“以后都允许”的命令前缀，按项目编号分开（只在让 AI 测试时生效）
    pub ai_test_allowed: std::collections::BTreeMap<String, Vec<String>>,
    #[serde(rename = "model")]
    pub models: Vec<Model>,
}

/// 内置模型清单（设置文件还没有时用它）。Claude 用完整模型名：别名会随 CLI 升级悄悄换版本。
fn builtin_models() -> Vec<Model> {
    let claude = [
        ("claude-opus-5-5", "Claude Opus 5.5", "最强，适合难任务；用量大时很贵"),
        ("claude-sonnet-5-5", "Claude Sonnet 5.5", "均衡，日常开发"),
        ("claude-haiku-5-5", "Claude Haiku 5.5", "最便宜最快，适合轻量的活"),
        ("claude-fable-5-2", "Claude Fable 5.2", ""),
        ("claude-fable-5-1", "Claude Fable 5.1", ""),
    ];
    // Copilot 的备用清单，正常以“读取模型清单”的结果为准
    let copilot = ["auto", "claude-sonnet-5.5", "claude-opus-5.5", "claude-haiku-5.5", "gpt-6.1-sol", "gemini-3.8-flash", "grok-4.7"];
    let model = |provider: &str, id: &str, label: &str, note: &str| Model { provider: provider.into(), model_id: id.into(), label: label.into(), note: note.into(), enabled: true, builtin: true };
    claude.iter().map(|(id, label, note)| model("claude", id, label, note)).chain(copilot.iter().map(|id| model("copilot", id, id, ""))).collect()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            concurrency: 3,
            silence_minutes: 30,
            keep_awake: true,
            paused: false,
            pause_at_percent: 95,
            sandbox_domains: Vec::new(),
            copilot_program: String::new(),
            disabled_engines: Vec::new(),
            ai_test_allowed: Default::default(),
            models: builtin_models(),
        }
    }
}

const FILE: &str = "settings.toml";

pub fn load(data_root: &Path) -> Result<Settings> {
    let path = data_root.join(FILE);
    match files::read_optional(&path)? {
        Some(text) => toml::from_str(&text).with_context(|| format!("{} 格式有误", path.display())),
        None => Ok(Settings::default()),
    }
}

/// 记住一条让 AI 测试时“以后都允许”的命令前缀（这个项目）。
pub fn allow_for_ai_test(data_root: &Path, project_id: &str, prefix: &str) -> Result<()> {
    let mut settings = load(data_root)?;
    let list = settings.ai_test_allowed.entry(project_id.to_string()).or_default();
    if !list.iter().any(|p| p == prefix) {
        list.push(prefix.to_string());
        save(data_root, &settings)?;
    }
    Ok(())
}

pub fn save(data_root: &Path, settings: &Settings) -> Result<()> {
    files::write_atomic(&data_root.join(FILE), &toml::to_string_pretty(settings)?)
}
