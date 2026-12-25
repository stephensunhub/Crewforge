//! 运行项目命令。单独一个测试进程：进程登记是全局的，它的“应用正在退出”测试会让同进程里之后的命令起不来。

use crewforge_engine::command::{run, run_watched, shell};
use std::time::Duration;

#[tokio::test]
async fn output_and_exit_code_are_returned() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(dir.path(), "echo 一; echo 二 >&2; exit 3", Duration::from_secs(30)).await.unwrap();
    assert_eq!((out.code, out.timed_out, out.text.as_str()), (Some(3), false, "一\n二\n"));
}

#[tokio::test]
async fn timeout_kills_what_the_command_started() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(dir.path(), "(sleep 2; touch late) & sleep 60", Duration::from_millis(500)).await.unwrap();
    assert!(out.timed_out && out.code.is_none());
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!dir.path().join("late").exists(), "后台起的进程也要结束");
}

#[tokio::test]
async fn lines_arrive_while_the_command_is_still_running() {
    let dir = tempfile::tempdir().unwrap();
    let seen = std::sync::Mutex::new(Vec::new());
    let start = std::time::Instant::now();
    let on_line = |l: &str| seen.lock().unwrap().push((l.to_string(), start.elapsed()));
    let out = run_watched(dir.path(), &shell("echo 一; printf '10%%\\r20%%\\r'; sleep 3; printf 完"), &[], Duration::from_secs(30), &on_line).await.unwrap();
    assert_eq!(out.text, "一\n10%\r20%\r完", "完整输出不变");
    let seen = seen.into_inner().unwrap();
    assert_eq!(seen.iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["一", "10%", "20%", "完"]);
    assert!(seen[3].1 - seen[0].1 > Duration::from_secs(1), "第一行不用等命令结束");
}
