//! 运行项目命令。单独一个测试进程：进程登记是全局的，它的“应用正在退出”测试会让同进程里之后的命令起不来。

use crewforge_engine::command::run;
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
