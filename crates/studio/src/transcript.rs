//! 每个需求（或对话）的执行记录：谁、被要求做什么、说了什么、用了哪些工具、结果如何。
//! 存在应用数据目录的 `transcripts/<项目>/<编号>.jsonl`，只给人看，流程不依赖它。

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};

/// 单条里的长文本（命令输出、文件内容）超过这个长度截断。
const LIMIT: usize = 8000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    /// 毫秒
    pub at: i64,
    /// run_start | text | thinking | tool | result | approval | note | run_end | check_start | check_end（系统检查）
    pub kind: String,
    /// 角色键；系统消息为空
    pub role: String,
    pub data: Value,
}

fn path(data_root: &Path, project_id: &str, thread: &str) -> PathBuf {
    data_root.join("transcripts").join(project_id).join(format!("{thread}.jsonl"))
}

fn trim(value: &mut Value) {
    match value {
        Value::String(text) if text.chars().count() > LIMIT => {
            let head: String = text.chars().take(LIMIT).collect();
            *text = format!("{head}\n…（太长，这里只保留前 {LIMIT} 个字）");
        }
        Value::Array(items) => items.iter_mut().for_each(trim),
        Value::Object(map) => map.values_mut().for_each(trim),
        _ => {}
    }
}

pub fn append(data_root: &Path, project_id: &str, thread: &str, kind: &str, role: &str, mut data: Value) -> Result<()> {
    trim(&mut data);
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis() as i64;
    let line = serde_json::to_string(&Entry { at, kind: kind.into(), role: role.into(), data })?;
    let path = path(data_root, project_id, thread);
    std::fs::create_dir_all(path.parent().context("记录路径无效")?)?;
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&path).with_context(|| format!("无法写入 {}", path.display()))?;
    file.write_all(format!("{line}\n").as_bytes())?;
    Ok(())
}

/// 最近的 limit 条。写到一半的行跳过。
pub fn read(data_root: &Path, project_id: &str, thread: &str, limit: usize) -> Result<Vec<Entry>> {
    let path = path(data_root, project_id, thread);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("无法读取 {}", path.display())),
    };
    let mut entries: Vec<Entry> = text.lines().rev().filter_map(|l| serde_json::from_str(l).ok()).take(limit).collect();
    entries.reverse();
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keeps_the_latest_entries_and_trims_long_text() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read(dir.path(), "p", "001", 10).unwrap().is_empty());
        for i in 0..3 {
            append(dir.path(), "p", "001", "text", "developer", json!({"text": format!("第{i}条")})).unwrap();
        }
        append(dir.path(), "p", "001", "result", "developer", json!({"content": "长".repeat(LIMIT + 5)})).unwrap();
        let entries = read(dir.path(), "p", "001", 2).unwrap();
        assert_eq!(entries.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(), ["text", "result"]);
        assert_eq!(entries[0].data["text"], "第2条");
        assert!(entries[1].data["content"].as_str().unwrap().ends_with("个字）"));
    }
}
