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
    #[serde(rename = "model")]
    pub models: Vec<Model>,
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
            models: Vec::new(),
        }
    }
}

const FILE: &str = "settings.toml";

pub fn exists(data_root: &Path) -> bool {
    data_root.join(FILE).exists()
}

pub fn load(data_root: &Path) -> Result<Settings> {
    let path = data_root.join(FILE);
    match files::read_optional(&path)? {
        Some(text) => toml::from_str(&text).with_context(|| format!("{} 格式有误", path.display())),
        None => Ok(Settings::default()),
    }
}

pub fn save(data_root: &Path, settings: &Settings) -> Result<()> {
    files::write_atomic(&data_root.join(FILE), &toml::to_string_pretty(settings)?)
}
