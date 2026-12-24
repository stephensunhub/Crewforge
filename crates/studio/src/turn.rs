//! 同一个项目里要一个一个来的事：跑测试（用固定端口、共用数据库的测试同时跑会互相弄失败），和合进主分支
//! （后一个要在前一个合完的主分支上重新检查）。各需求照样并行写用例、拆任务、核对，只在这两处排队，先到先走。
//!
//! 两个队同时要占时先占合并、再占测试，不会互相等死。只管系统自己跑的；角色在会话里自己跑测试管不到。

use crate::flow::{self, Observer};
use crate::session::{STOPPED, Stoppable};
use anyhow::Result;
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Queue {
    Tests,
    Merge,
}

/// 占着就是轮到了，丢掉就让给下一个。
pub(crate) type Turn = tokio::sync::OwnedMutexGuard<()>;

fn queue(project_id: &str, which: Queue) -> Arc<tokio::sync::Mutex<()>> {
    static QUEUES: LazyLock<Mutex<HashMap<(String, Queue), Arc<tokio::sync::Mutex<()>>>>> = LazyLock::new(Default::default);
    QUEUES.lock().unwrap().entry((project_id.into(), which)).or_default().clone()
}

/// 安静地等到轮上。
pub(crate) async fn quietly(project_id: &str, which: Queue) -> Turn {
    queue(project_id, which).lock_owned().await
}

/// 等到轮上。要等的时候记进执行记录（界面显示在排队），能点停止。
pub(crate) async fn wait(data_root: &Path, project_id: &str, thread: &str, which: Queue, observer: &dyn Observer) -> Result<Turn> {
    if let Ok(turn) = queue(project_id, which).try_lock_owned() {
        return Ok(turn);
    }
    let what = match which {
        Queue::Tests => "排队，等别的需求跑完测试",
        Queue::Merge => "排队，等别的需求合并完",
    };
    let (_stoppable, signal) = Stoppable::register(project_id, thread);
    let log = |kind: &str, data| crate::transcript::append(data_root, project_id, thread, kind, "", data);
    let started = std::time::Instant::now();
    log("check_start", json!({"what": what, "waiting": true}))?;
    observer.changed();
    let result = tokio::select! {
        biased;
        _ = signal.notified() => Err(flow::not_run(anyhow::anyhow!(STOPPED))),
        turn = quietly(project_id, which) => Ok(turn),
    };
    log("check_end", json!({"what": what, "waiting": true, "ok": result.is_ok(), "error": result.as_ref().err().map(|e| e.to_string()), "duration_ms": started.elapsed().as_millis() as u64}))?;
    observer.changed();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::role::Role;
    use crewforge_engine::provider::claude::AgentEvent;

    struct Quiet;
    impl Observer for Quiet {
        fn event(&self, _: Role, _: &AgentEvent) {}
        fn changed(&self) {}
    }

    #[tokio::test]
    async fn one_at_a_time_per_project_and_waiting_can_be_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let first = wait(dir.path(), "甲", "001", Queue::Tests, &Quiet).await.unwrap();
        // 别的项目、别的队不受影响
        drop(wait(dir.path(), "乙", "001", Queue::Tests, &Quiet).await.unwrap());
        drop(wait(dir.path(), "甲", "001", Queue::Merge, &Quiet).await.unwrap());
        assert!(crate::transcript::read(dir.path(), "甲", "001", 10).unwrap().is_empty(), "不用等就不记");

        let stopped = tokio::join!(wait(dir.path(), "甲", "002", Queue::Tests, &Quiet), async {
            while !crate::session::stop("甲", "002") {
                tokio::task::yield_now().await;
            }
        });
        assert_eq!(stopped.0.unwrap_err().to_string(), STOPPED);
        let log = crate::transcript::read(dir.path(), "甲", "002", 10).unwrap();
        assert_eq!(log.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(), ["check_start", "check_end"]);

        // 停掉的不占位置；前一个让出来就轮到
        let next = tokio::join!(wait(dir.path(), "甲", "003", Queue::Tests, &Quiet), async { drop(first) });
        assert!(next.0.is_ok());
    }
}
