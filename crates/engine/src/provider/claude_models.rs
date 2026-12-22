//! 读 Claude Code 自己列出的模型：当前账号能用哪些、别名现在指向哪个。
//!
//! 没有对应的命令，用程序接口的 `initialize` 控制请求，它的回答里带模型清单；不发消息，不花额度。
//! 官方 TypeScript SDK 的 `supportedModels()` 返回的就是这份清单（字段 `value`、`resolvedModel`、`displayName`）。

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    /// 传给 --model：完整模型名，或别名
    pub id: String,
    pub label: String,
    /// 别名现在指向的模型；完整模型名是 None
    pub points_to: Option<String>,
}

pub struct Models {
    pub list: Vec<Listed>,
    /// Claude Code 的版本，如 2.1.333
    pub version: String,
}

pub async fn list(program: &str) -> Result<Models> {
    let mut child = Command::new(program)
        .args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--setting-sources", ""])
        // 不在任何项目里运行
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("无法运行 {program}"))?;
    let mut stdin = child.stdin.take().context("无法获取 stdin")?;
    let mut lines = BufReader::new(child.stdout.take().context("无法获取 stdout")?).lines();
    let request = json!({"type": "control_request", "request_id": "models", "request": {"subtype": "initialize"}});
    let answer = async {
        stdin.write_all(format!("{request}\n").as_bytes()).await?;
        stdin.flush().await?;
        while let Some(line) = lines.next_line().await? {
            if let Some(found) = parse(&line) {
                return Ok(found);
            }
        }
        bail!("{program} 没有给出模型清单就退出了（可能没登录，或版本太旧）")
    };
    let found = tokio::time::timeout(TIMEOUT, answer).await.map_err(|_| anyhow::anyhow!("{program} 在 {} 秒内没有给出模型清单", TIMEOUT.as_secs()))?;
    let _ = child.kill().await;
    found
}

/// 认出 `initialize` 的回答；别的行返回 None。
fn parse(line: &str) -> Option<Models> {
    let v: Value = serde_json::from_str(line).ok()?;
    if v["type"] != "control_response" || v["response"]["request_id"] != "models" {
        return None;
    }
    let answer = &v["response"]["response"];
    let mut list: Vec<Listed> = Vec::new();
    let mut add = |item: Listed| {
        if !list.iter().any(|x| x.id == item.id) {
            list.push(item);
        }
    };
    for m in answer["models"].as_array().into_iter().flatten() {
        let Some(value) = m["value"].as_str().filter(|v| !v.is_empty()) else { continue };
        // default 就是“不指定”，界面上已经有
        if value == "default" || m["disabled"] == true {
            continue;
        }
        let real = m["resolvedModel"].as_str().filter(|r| !r.is_empty()).unwrap_or(value);
        let name = m["displayName"].as_str().unwrap_or(real);
        if real != value {
            let mut letters = value.chars();
            let family: String = letters.next().map(|c| c.to_uppercase().chain(letters).collect()).unwrap_or_default();
            add(Listed { id: value.into(), label: format!("{family}（总是最新）"), points_to: Some(real.into()) });
        }
        add(Listed { id: real.into(), label: format!("Claude {name}"), points_to: None });
    }
    Some(Models { list, version: answer["claude_code_version"].as_str().unwrap_or_default().into() })
}

/// 要先升级 Claude Code 才能用的新模型：(模型, 需要的版本)。`config` 是 `~/.claude.json` 的内容。
/// 这是 Claude Code 的内部缓存，格式没有承诺；认不出就当没有。
pub fn locked(config: &str, version: &str) -> Vec<(String, String)> {
    let Ok(v) = serde_json::from_str::<Value>(config) else { return Vec::new() };
    v["additionalModelOptionsCache"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["disabled"] == true)
        .filter_map(|m| {
            let needed = m["description"].as_str()?.strip_prefix("Update to ")?.split(['+', ' ']).next()?.to_string();
            // 已经升级过、缓存还没刷新的不算
            (numbers(&needed)? > numbers(version).unwrap_or_default()).then(|| (m["label"].as_str().unwrap_or_default().trim_end_matches(" (disabled)").to_string(), needed))
        })
        .collect()
}

fn numbers(version: &str) -> Option<Vec<u32>> {
    version.split('.').map(|n| n.parse().ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_and_full_names_are_listed_once() {
        let line = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "models", "response": {
            "claude_code_version": "2.1.333",
            "models": [
                {"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)"},
                {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5"},
                {"value": "claude-opus-5-5", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5"},
                {"value": "claude-opus-5", "displayName": "Opus 5"},
                {"value": "cc-update-required-1", "displayName": "Opus 5.6", "disabled": true},
            ]}}}).to_string();
        let found = parse(&line).unwrap();
        let got: Vec<(&str, &str, Option<&str>)> = found.list.iter().map(|m| (m.id.as_str(), m.label.as_str(), m.points_to.as_deref())).collect();
        assert_eq!(got, [("opus", "Opus（总是最新）", Some("claude-opus-5-5")), ("claude-opus-5-5", "Claude Opus 5.5", None), ("claude-opus-5", "Claude Opus 5", None)]);
        assert_eq!(found.version, "2.1.333");
        assert!(parse(r#"{"type":"system","subtype":"init"}"#).is_none());
    }

    #[test]
    fn models_that_need_an_upgrade_are_named() {
        let config = r#"{"additionalModelOptionsCache": [
            {"label": "Opus 5.6 (disabled)", "description": "Update to 2.1.354+ to use Opus 5.6", "disabled": true},
            {"label": "别的", "description": "写法变了", "disabled": true}]}"#;
        assert_eq!(locked(config, "2.1.333"), [("Opus 5.6".to_string(), "2.1.354".to_string())]);
        assert!(locked(config, "2.1.354").is_empty() && locked(config, "2.2.0").is_empty(), "升级后不再提示");
        assert!(locked("不是 JSON", "2.1.333").is_empty() && locked("{}", "2.1.333").is_empty());
    }

    #[tokio::test]
    async fn a_program_that_exits_without_a_list_is_reported() {
        let error = list("true").await.err().unwrap().to_string();
        assert!(!error.is_empty());
        assert!(list("没有这个程序").await.is_err());
    }

    /// 用本机真的 Claude Code：cargo test -p crewforge-engine real_claude -- --ignored --nocapture
    #[tokio::test]
    #[ignore = "要本机装了并登录 Claude Code"]
    async fn real_claude_lists_its_models() {
        let found = list("claude").await.unwrap();
        println!("{}\n{:#?}", found.version, found.list);
        assert!(found.list.iter().any(|m| m.points_to.is_some()) && found.list.iter().any(|m| m.points_to.is_none()));
        let config = std::fs::read_to_string(std::path::Path::new(&std::env::var("HOME").unwrap()).join(".claude.json")).unwrap_or_default();
        println!("要升级才能用：{:?}", locked(&config, &found.version));
    }
}
