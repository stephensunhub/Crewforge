//! 应用设置：数据目录里的 settings.toml，可手改。每次执行时重新读取。

use crate::files;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Model {
    /// claude、copilot、codex 或 antigravity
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

/// 内置模型清单（设置文件还没有时用它）。Claude 用完整模型名：别名会随 CLI 升级换版本，
/// 只在同步后作为标明“总是最新”的选项给出，由人自己选。
fn builtin_models() -> Vec<Model> {
    let claude = [
        ("claude-opus-5-5", "Claude Opus 5.5", "最强，适合难任务；用量大时很贵"),
        ("claude-sonnet-5-5", "Claude Sonnet 5.5", "均衡，日常开发"),
        ("claude-haiku-5-5", "Claude Haiku 5.5", "最便宜最快，适合轻量的活"),
        ("claude-fable-5-2", "Claude Fable 5.2", ""),
        ("claude-fable-5-1", "Claude Fable 5.1", ""),
    ];
    // Copilot 的备用清单，正常以“同步模型”的结果为准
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
            models: builtin_models(),
        }
    }
}

/// 说明里自动写的部分，同步时更新；人改过的不动
const POINTS_TO: &str = "现在指向 ";

impl Settings {
    /// 把引擎列出的模型并进清单：没有的加上，已有的保留启用状态、名称和说明。返回新增几个。
    /// 每项是 (模型名, 显示名, 别名现在指向的模型)。
    pub fn merge_models(&mut self, provider: &str, found: Vec<(String, String, Option<String>)>) -> usize {
        let mut added = 0;
        for (id, label, points_to) in found {
            let note = points_to.map(|m| format!("{POINTS_TO}{m}")).unwrap_or_default();
            match self.models.iter_mut().find(|m| m.provider == provider && m.model_id == id) {
                Some(old) if !note.is_empty() && old.note.starts_with(POINTS_TO) => old.note = note,
                Some(_) => {}
                None => {
                    self.models.push(Model { provider: provider.into(), model_id: id, label, note, enabled: true, builtin: false });
                    added += 1;
                }
            }
        }
        added
    }
}

const FILE: &str = "settings.toml";

/// 给角色的规范：(键, 文件名, 内置内容)。`common` 所有角色都带，其余按角色带。
const RULES: &[(&str, &str, &str)] = &[
    ("common", "通用.md", include_str!("../templates/规范/通用.md")),
    ("architect", "架构师.md", include_str!("../templates/规范/架构师.md")),
    ("tester", "测试.md", include_str!("../templates/规范/测试.md")),
    ("developer", "开发.md", include_str!("../templates/规范/开发.md")),
];

fn rules_entry(data_root: &Path, key: &str) -> Result<(std::path::PathBuf, &'static str)> {
    let (_, file, builtin) = RULES.iter().find(|(k, _, _)| *k == key).with_context(|| format!("没有这一份规范：{key}"))?;
    Ok((data_root.join("规范").join(file), *builtin))
}

/// 每次执行时读取；没改过用内置的，改成空的就不带。
pub fn rules(data_root: &Path, key: &str) -> Result<String> {
    let (path, builtin) = rules_entry(data_root, key)?;
    Ok(files::read_optional(&path)?.unwrap_or_else(|| builtin.to_string()))
}

pub fn save_rules(data_root: &Path, key: &str, text: &str) -> Result<()> {
    // Claude 的系统提示走命令行参数，不能无限长
    if text.chars().count() > 20_000 {
        anyhow::bail!("一份规范最多 20000 字，现在是 {} 字", text.chars().count());
    }
    files::write_atomic(&rules_entry(data_root, key)?.0, text)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syncing_adds_new_models_and_keeps_your_choices() {
        let mut s = Settings::default();
        let before = s.models.len();
        s.models[0].enabled = false;
        let old = s.models[0].clone();
        let found = |to: &str| vec![("opus".to_string(), "Opus".to_string(), Some(to.to_string())), (old.model_id.clone(), "别的名字".to_string(), None)];
        assert_eq!(s.merge_models("claude", found("a")), 1);
        assert_eq!(s.models[0], old, "停用状态、名称和说明不变");
        assert_eq!(s.merge_models("claude", found("b")), 0);
        assert_eq!((s.models.len(), s.models[before].note.as_str()), (before + 1, "现在指向 b"), "别名指向的模型跟着更新");
        s.models[before].note = "我写的".into();
        s.merge_models("claude", found("c"));
        assert_eq!(s.models[before].note, "我写的");
        assert_eq!(s.merge_models("codex", found("a")), 2, "引擎之间不混");
    }
}
