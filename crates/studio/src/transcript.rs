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
    /// run_start | text | thinking | tool | result | approval | note | run_end | check_start | check_end（系统检查）；
    /// 读取时还可能有 omitted：这里原来有 `count` 步较早的操作，明细没带上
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
    // 发给角色的指示留全文：要做的事常写在最后（比如这一批测哪些用例），截掉就看不到让它做什么了
    let instruction = if kind == "run_start" { data.get_mut("instruction").map(Value::take) } else { None };
    trim(&mut data);
    if let Some(text) = instruction {
        data["instruction"] = text;
    }
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis() as i64;
    let line = serde_json::to_string(&Entry { at, kind: kind.into(), role: role.into(), data })?;
    let path = path(data_root, project_id, thread);
    std::fs::create_dir_all(path.parent().context("记录路径无效")?)?;
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&path).with_context(|| format!("无法写入 {}", path.display()))?;
    file.write_all(format!("{line}\n").as_bytes())?;
    Ok(())
}

/// 删掉整份执行记录；没有也算删好了。
pub(crate) fn remove(data_root: &Path, project_id: &str, thread: &str) -> Result<()> {
    let path = path(data_root, project_id, thread);
    match std::fs::remove_file(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e).with_context(|| format!("无法删除 {}", path.display())),
        _ => Ok(()),
    }
}

/// 操作的明细（工具、输出、思考）只留最近的 limit 条；双方说的话、审批和检查全部留着，不然长会话里会被操作记录挤掉。
pub fn recent(entries: Vec<Entry>, limit: usize) -> Vec<Entry> {
    let detail = |e: &Entry| matches!(e.kind.as_str(), "tool" | "result" | "thinking");
    let mut extra = entries.iter().filter(|e| detail(e)).count().saturating_sub(limit);
    let mut kept: Vec<Entry> = Vec::with_capacity(entries.len());
    for entry in entries {
        if extra == 0 || !detail(&entry) {
            kept.push(entry);
            continue;
        }
        extra -= 1;
        if entry.kind != "tool" {
            continue;
        }
        match kept.last_mut().filter(|e| e.kind == "omitted") {
            Some(last) => last.data["count"] = (last.data["count"].as_u64().unwrap_or(0) + 1).into(),
            None => kept.push(Entry { kind: "omitted".into(), data: serde_json::json!({"count": 1}), ..entry }),
        }
    }
    kept
}

/// 执行记录，操作明细按 [`recent`] 只留最近的 limit 条。写到一半的行跳过。
pub fn read(data_root: &Path, project_id: &str, thread: &str, limit: usize) -> Result<Vec<Entry>> {
    let path = path(data_root, project_id, thread);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("无法读取 {}", path.display())),
    };
    Ok(recent(text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect(), limit))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keeps_every_word_but_only_the_latest_steps() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read(dir.path(), "p", "001", 10).unwrap().is_empty());
        let add = |kind: &str, data: Value| append(dir.path(), "p", "001", kind, "developer", data).unwrap();
        add("run_start", json!({"instruction": "做这件事"}));
        for i in 0..3 {
            add("tool", json!({"id": i}));
            add("result", json!({"id": i, "content": "好"}));
        }
        add("text", json!({"text": "说到一半"}));
        add("tool", json!({"id": 3}));
        add("result", json!({"id": 3, "content": "长".repeat(LIMIT + 5)}));
        add("text", json!({"text": "做完了"}));
        let entries = read(dir.path(), "p", "001", 2).unwrap();
        assert_eq!(entries.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(), ["run_start", "omitted", "text", "tool", "result", "text"]);
        assert_eq!(entries[1].data["count"], 3, "没带上的操作要说明有几步");
        assert_eq!(entries[3].data["id"], 3);
        assert!(entries[4].data["content"].as_str().unwrap().ends_with("个字）"));
        assert_eq!(read(dir.path(), "p", "001", 100).unwrap().len(), 11, "没超过就原样");
    }

    #[test]
    fn instructions_are_kept_whole() {
        let dir = tempfile::tempdir().unwrap();
        let long = format!("{}要测的用例：C-甲-001", "说明".repeat(LIMIT));
        append(dir.path(), "p", "001", "run_start", "tester", json!({"instruction": long, "purpose": "ai_test"})).unwrap();
        let entry = read(dir.path(), "p", "001", 1).unwrap().remove(0);
        assert_eq!(entry.data["instruction"], long);
        assert_eq!(entry.data["purpose"], "ai_test");
    }
}
