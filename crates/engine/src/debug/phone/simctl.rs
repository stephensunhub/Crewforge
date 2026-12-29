//! 虚拟 iPhone：用 Xcode 自带的 simctl 建、开机、装应用。全部在后台，不打开模拟器窗口。
//!
//! 先准备一台开过机的底板设备，各工作区从它复制：第一次开机要半分钟，复制再开机只要几秒。

use crate::command;
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

const QUICK: Duration = Duration::from_secs(60);
const BOOT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Device {
    pub udid: String,
    pub name: String,
    pub booted: bool,
}

pub(super) struct Simctl {
    /// `xcrun`，测试里换成假的
    pub xcrun: PathBuf,
    root: PathBuf,
    /// 这个数据目录的设备都以它开头：几份 Crewforge 数据互不清理对方的
    pub prefix: String,
}

/// 没有这台设备。
fn is_gone(e: &anyhow::Error) -> bool {
    format!("{e:#}").contains("Invalid device")
}

impl Simctl {
    pub fn new(root: &Path, xcrun: PathBuf) -> Self {
        let mark = root.to_string_lossy().bytes().fold(0x811c9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x01000193));
        Self { xcrun, root: root.into(), prefix: format!("crewforge-{mark:08x}-") }
    }

    /// 运行 `xcrun <参数>`，返回输出。
    pub async fn run(&self, args: &[&str], limit: Duration) -> Result<String> {
        let argv: Vec<String> = std::iter::once(self.xcrun.to_string_lossy().into_owned()).chain(args.iter().map(|a| a.to_string())).collect();
        let out = command::run_args(&self.root, &argv, &[], limit).await.context("用不了 Xcode 的命令行工具，模拟器要先装 Xcode")?;
        match out.code {
            Some(0) => Ok(out.text),
            Some(_) => bail!("{} 没有成功：{}", args[..args.len().min(2)].join(" "), out.text.trim()),
            None => bail!("{} 超过 {} 秒没有结束", args[..args.len().min(2)].join(" "), limit.as_secs()),
        }
    }

    async fn list(&self, what: &str) -> Result<Value> {
        let text = self.run(&["simctl", "list", "-j", what], QUICK).await?;
        // 错误输出里的提示混在一起，可能在前也可能在后：从第一个 { 读一段
        let from = text.find('{').unwrap_or(0);
        serde_json::Deserializer::from_str(&text[from..]).into_iter().next().context("simctl 没有列出内容")?.with_context(|| format!("看不懂 simctl 的输出：{}", text.chars().take(200).collect::<String>()))
    }

    /// 这个数据目录建的设备。
    pub async fn devices(&self) -> Result<Vec<Device>> {
        let all = self.list("devices").await?;
        let text = |d: &Value, name: &str| d[name].as_str().unwrap_or_default().to_string();
        Ok(all["devices"]
            .as_object()
            .into_iter()
            .flat_map(|by| by.values())
            .filter_map(Value::as_array)
            .flatten()
            .map(|d| Device { udid: text(d, "udid"), name: text(d, "name"), booted: d["state"] == "Booted" })
            .filter(|d| d.name.starts_with(&self.prefix))
            .collect())
    }

    /// 建底板设备并开一次机。返回编号。
    pub async fn make_base(&self) -> Result<String> {
        let runtimes = self.list("runtimes").await?;
        let (runtime, model) = newest(&runtimes).context("这台 Mac 没有能用的 iOS 模拟器系统：在 Xcode 的 Settings → Components 里装一个")?;
        let udid = udid_in(&self.run(&["simctl", "create", &format!("{}base", self.prefix), &model, &runtime], QUICK).await?)?;
        self.boot(&udid).await?;
        self.shutdown(&udid).await?;
        Ok(udid)
    }

    pub async fn copy(&self, base: &str, key: &str) -> Result<String> {
        udid_in(&self.run(&["simctl", "clone", base, &format!("{}{}", self.prefix, key.replace('/', "-"))], BOOT).await?)
    }

    /// 开机并等到能用；已经开着就马上返回。
    pub async fn boot(&self, udid: &str) -> Result<()> {
        self.run(&["simctl", "bootstatus", udid, "-b"], BOOT).await.map(|_| ())
    }

    /// 已经关着的、已经不在了的（人在 Xcode 里删过）不算错。
    pub async fn shutdown(&self, udid: &str) -> Result<()> {
        match self.run(&["simctl", "shutdown", udid], QUICK).await {
            Err(e) if !format!("{e:#}").contains("current state: Shutdown") && !is_gone(&e) => Err(e),
            _ => Ok(()),
        }
    }

    pub async fn delete(&self, udid: &str) -> Result<()> {
        self.shutdown(udid).await?;
        match self.run(&["simctl", "delete", udid], QUICK).await {
            Err(e) if !is_gone(&e) => Err(e),
            _ => Ok(()),
        }
    }

    pub async fn install(&self, udid: &str, app: &Path) -> Result<()> {
        self.run(&["simctl", "install", udid, &app.to_string_lossy()], BOOT).await.map(|_| ())
    }

    /// 应用最近的日志。
    pub async fn log(&self, udid: &str, process: &str) -> Result<String> {
        // 系统和测试框架借应用的进程写的不算
        let only = format!("process == \"{}\" AND eventType == logEvent AND NOT subsystem BEGINSWITH \"com.apple.\"", process.replace(['"', '\\'], ""));
        self.run(&["simctl", "spawn", udid, "log", "show", "--last", "1m", "--style", "compact", "--predicate", &only], QUICK).await
    }
}

/// 最新的 iOS，和它支持的最新一代 iPhone Pro。
fn newest(runtimes: &Value) -> Option<(String, String)> {
    let version = |r: &Value| -> Vec<u32> { r["version"].as_str().unwrap_or_default().split('.').filter_map(|n| n.parse().ok()).collect() };
    runtimes["runtimes"]
        .as_array()?
        .iter()
        .filter(|r| r["isAvailable"] == true && r["platform"] == "iOS")
        .filter_map(|r| {
            let model = r["supportedDeviceTypes"].as_array()?.iter().filter_map(|t| {
                let number: u32 = t["name"].as_str()?.strip_prefix("iPhone ")?.strip_suffix(" Pro")?.parse().ok()?;
                Some((number, t["identifier"].as_str()?.to_string()))
            });
            Some((version(r), r["identifier"].as_str()?.to_string(), model.max()?.1))
        })
        .max()
        .map(|(_, runtime, model)| (runtime, model))
}

/// 输出里的设备编号。
fn udid_in(text: &str) -> Result<String> {
    text.split_whitespace().find(|w| uuid::Uuid::parse_str(w).is_ok()).map(str::to_string).with_context(|| format!("simctl 没有给出设备编号：{}", text.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_newest_ios_and_iphone_pro_are_picked() {
        let phone = |name: &str| json!({"name": name, "identifier": format!("type.{name}")});
        let runtimes = json!({"runtimes": [
            {"platform": "iOS", "version": "27.10", "isAvailable": true, "identifier": "r27.10", "supportedDeviceTypes": [phone("iPhone 9"), phone("iPhone 18 Pro"), phone("iPhone 17 Pro"), phone("iPhone 18 Pro Max")]},
            {"platform": "iOS", "version": "27.9", "isAvailable": true, "identifier": "r27.9", "supportedDeviceTypes": [phone("iPhone 19 Pro")]},
            {"platform": "iOS", "version": "28.0", "isAvailable": false, "identifier": "r28", "supportedDeviceTypes": [phone("iPhone 20 Pro")]},
            {"platform": "iOS", "version": "27.11", "isAvailable": true, "identifier": "只有折叠屏", "supportedDeviceTypes": [phone("iPhone Duo")]},
            {"platform": "watchOS", "version": "30", "isAvailable": true, "identifier": "w", "supportedDeviceTypes": []},
        ]});
        assert_eq!(newest(&runtimes), Some(("r27.10".into(), "type.iPhone 18 Pro".into())));
        assert_eq!(newest(&json!({"runtimes": []})), None);
    }
}
