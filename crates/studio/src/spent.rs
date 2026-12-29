//! Claude 每次执行花了多少：CLI 报的费用和按模型用量是会话累计值，这里负责“之前记过多少”和旧记录的换算。
//!
//! `run_finished` 里的 `cost_usd`、`models` 是本次的，`session_total` 是当时的会话累计值。
//! 没有 `session_total` 的是旧记录（2026-12-22 之前），它的 `cost_usd`、`models` 本身就是累计值；
//! 文件不改写，读取时换算。
//!
//! 某次执行失败没记下费用时，那次的花费会算进同一会话的下一次，合计不变。

use anyhow::Result;
use crewforge_engine::provider::claude::SessionTotal;
use crewforge_store::app::{AppData, Event};
use serde_json::json;
use std::collections::HashMap;

pub(crate) const SESSION_TOTAL: &str = "session_total";

fn is_claude_run(e: &Event) -> bool {
    // 做完了但没提交成的（run_failed）也带着用量；中途失败的没有
    (e.kind == "run_finished" || (e.kind == "run_failed" && !is_old(e))) && e.data["engine"].as_str().unwrap_or("claude") == "claude"
}

fn is_old(e: &Event) -> bool {
    e.data[SESSION_TOTAL].is_null()
}

/// 这次执行结束时的会话累计值；没有费用数据是 None。
fn total_at(e: &Event) -> Option<SessionTotal> {
    if !is_old(e) {
        return serde_json::from_value(e.data[SESSION_TOTAL].clone()).ok();
    }
    Some(SessionTotal { cost_usd: e.data["cost_usd"].as_f64()?, models: serde_json::from_value(e.data["models"].clone()).unwrap_or_default() })
}

/// 这个会话已经记到的累计值，续接时交给 CLI 适配器减掉。
pub(crate) fn counted(events: &[Event], session_id: &str) -> SessionTotal {
    events
        .iter()
        .rev()
        .filter(|e| is_claude_run(e) && e.data["session_id"] == session_id)
        .filter_map(total_at)
        .find(|t| !t.is_empty())
        .unwrap_or_default()
}

/// 把旧记录的费用和按模型用量换成本次的；新记录不动。`events` 要是从头开始、按先后排的全部事件。
pub fn per_run(events: &mut [Event]) {
    let mut before: HashMap<String, SessionTotal> = HashMap::new();
    for e in events.iter_mut().filter(|e| is_claude_run(e)) {
        let Some(session) = e.data["session_id"].as_str().map(str::to_string) else { continue };
        let Some(total) = total_at(e) else { continue };
        if is_old(e) {
            let own = ["input_tokens", "output_tokens", "cache_read_tokens", "cache_creation_tokens"].map(|k| e.data[k].as_u64().unwrap_or(0));
            let run = total.since(before.get(&session).unwrap_or(&SessionTotal::default()), own);
            e.data["cost_usd"] = json!(run.cost_usd);
            e.data["models"] = json!(run.models);
        }
        if !total.is_empty() {
            before.insert(session, total);
        }
    }
}

/// 执行记录，末尾的费用是本次的。旧的 `run_end` 没有会话编号，
/// 按角色和原来的费用数字找到它对应的 `run_finished`（紧跟在后面写的），用换算后的值。
pub fn transcript(app: &AppData, project_id: &str, thread: &str, limit: usize) -> Result<Vec<crate::transcript::Entry>> {
    let mut entries = crate::transcript::read(app.root(), project_id, thread, limit)?;
    let raw = app.events()?.events;
    let mut converted = raw.clone();
    per_run(&mut converted);
    for entry in entries.iter_mut().filter(|e| e.kind == "run_end" && e.data["cost_usd"].is_number()) {
        let found = raw.iter().position(|e| {
            is_claude_run(e)
                && is_old(e)
                && e.at >= entry.at
                && e.project_id.as_deref() == Some(project_id)
                && e.data["requirement"] == thread
                && e.data["role"] == entry.role.as_str()
                && e.data["cost_usd"] == entry.data["cost_usd"]
        });
        if let Some(i) = found {
            entry.data["cost_usd"] = converted[i].data["cost_usd"].clone();
        }
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// 一次执行：本次输出 `output` 个 token，CLI 报的累计费用和累计输出。
    fn old(session: &str, output: u64, cost: f64, total_output: u64) -> Event {
        event(session, json!({"output_tokens": output, "cost_usd": cost, "models": models(total_output, cost)}))
    }

    fn new(session: &str, output: u64, cost: f64, total_cost: f64, total_output: u64) -> Event {
        event(session, json!({"output_tokens": output, "cost_usd": cost, "models": models(output, cost),
            SESSION_TOTAL: {"cost_usd": total_cost, "models": models(total_output, total_cost)}}))
    }

    fn models(output: u64, cost: f64) -> Value {
        json!([{"model": "sonnet", "input": 0, "output": output, "cache_read": 0, "cache_creation": 0, "cost_usd": cost}])
    }

    fn event(session: &str, mut data: Value) -> Event {
        data["session_id"] = json!(session);
        data["engine"] = json!("claude");
        Event { at: 1, kind: "run_finished".into(), project_id: Some("p".into()), data }
    }

    fn costs(mut events: Vec<Event>) -> Vec<(f64, u64)> {
        per_run(&mut events);
        events.iter().map(|e| (e.data["cost_usd"].as_f64().unwrap_or(-1.0), e.data["models"][0]["output"].as_u64().unwrap_or(0))).collect()
    }

    #[test]
    fn old_records_become_per_run_and_sessions_do_not_mix() {
        let events = vec![old("a", 10, 1.0, 10), old("b", 7, 0.5, 7), old("a", 5, 1.5, 15), old("b", 1, 0.75, 8), old("a", 1, 1.75, 16)];
        assert_eq!(costs(events), [(1.0, 10), (0.5, 7), (0.5, 5), (0.25, 1), (0.25, 1)]);
    }

    #[test]
    fn new_records_are_left_alone_next_to_old_ones() {
        let events = vec![old("a", 10, 1.0, 10), old("a", 5, 1.5, 15), new("a", 4, 0.25, 1.75, 19), new("a", 1, 0.25, 2.0, 20)];
        assert_eq!(counted(&events[..2], "a").cost_usd, 1.5, "第一条新记录从旧记录的累计值往后算");
        assert_eq!(counted(&events, "a").cost_usd, 2.0);
        assert_eq!(counted(&events, "没有的会话"), SessionTotal::default());
        assert_eq!(costs(events), [(1.0, 10), (0.5, 5), (0.25, 4), (0.25, 1)]);
        // 装回旧版又写了旧记录：照样从累计值往后算
        assert_eq!(costs(vec![new("a", 4, 1.0, 1.0, 4), old("a", 2, 1.5, 6)]), [(1.0, 4), (0.5, 2)]);
    }

    #[test]
    fn a_smaller_total_starts_over() {
        assert_eq!(costs(vec![old("a", 10, 1.0, 10), old("a", 2, 0.25, 2), old("a", 3, 0.75, 5)]), [(1.0, 10), (0.25, 2), (0.5, 3)]);
    }

    #[test]
    fn runs_without_a_cost_do_not_reset_the_total() {
        let mut failed = event("a", json!({"error": "中途退出"}));
        failed.kind = "run_failed".into();
        let login_expired = event("a", json!({"is_error": true, "cost_usd": 0.0, "models": [], "output_tokens": 0}));
        let events = vec![old("a", 10, 1.0, 10), failed, login_expired, old("a", 5, 1.5, 17)];
        assert_eq!(counted(&events[..3], "a").cost_usd, 1.0);
        // 失败那次的 2 个 token 算进下一次，合计不变
        assert_eq!(costs(events), [(1.0, 10), (-1.0, 0), (0.0, 0), (0.5, 7)]);
    }

    #[test]
    fn old_transcript_footers_show_the_cost_of_their_own_run() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = AppData::open(dir.path()).unwrap();
        for e in [old("a", 10, 1.0, 10), old("a", 5, 1.5, 15), new("a", 5, 0.25, 1.75, 20)] {
            crate::transcript::append(dir.path(), "p", "001", "run_end", "architect", json!({"cost_usd": e.data["cost_usd"]})).unwrap();
            let mut data = e.data;
            data["requirement"] = json!("001");
            data["role"] = json!("architect");
            app.append_event("run_finished", Some("p"), data).unwrap();
        }
        let shown: Vec<f64> = transcript(&app, "p", "001", 50).unwrap().iter().filter_map(|e| e.data["cost_usd"].as_f64()).collect();
        assert_eq!(shown, [1.0, 0.5, 0.25]);
    }
}
