//! 运行项目命令。单独一个测试进程：进程登记是全局的，它的“应用正在退出”测试会让同进程里之后的命令起不来。

use crewforge_engine::command::{run, run_watched, shell};
use std::time::Duration;

#[tokio::test]
async fn output_and_exit_code_are_returned() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(dir.path(), "echo 一; sleep 0.3; echo 二 >&2; exit 3", Duration::from_secs(30)).await.unwrap();
    assert_eq!((out.code, out.timed_out, out.text.as_str()), (Some(3), false, "一\n二\n"));
}

/// 警告走错误输出、真正的原因最后写在标准输出：看最后几行要看得到原因，不能被前面的警告盖住。
#[tokio::test]
async fn the_last_lines_are_what_the_command_said_last() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(dir.path(), "echo 开始; for i in $(seq 40); do echo 警告$i >&2; done; sleep 0.5; echo 没过：文档未改; exit 1", Duration::from_secs(30)).await.unwrap();
    assert_eq!(out.text.lines().last(), Some("没过：文档未改"), "{}", out.text);
    assert_eq!(out.text.lines().count(), 42);
    // 两边都放后台：macOS 的 sh 正在输出时有后台的结束，会自己多报一句“Interrupted system call”
    // 两边同时写，一行也不会拆开；没有换行就结束的不和别的行连在一起
    let out = run(dir.path(), "(for i in $(seq 300); do echo 甲甲甲甲甲甲甲甲; done) & (for i in $(seq 300); do echo 乙乙乙乙乙乙乙乙 >&2; done) & wait; printf 尾; sleep 0.3; echo 完 >&2", Duration::from_secs(30)).await.unwrap();
    let of = |want: &str| out.text.lines().filter(|l| *l == want).count();
    assert_eq!((of("甲甲甲甲甲甲甲甲"), of("乙乙乙乙乙乙乙乙"), of("尾"), of("完"), out.text.lines().count()), (300, 300, 1, 1, 602));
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
async fn a_background_process_left_behind_does_not_keep_the_command_running() {
    let dir = tempfile::tempdir().unwrap();
    let start = std::time::Instant::now();
    let out = run(dir.path(), "echo 开始; sleep 60 & echo 通过", Duration::from_secs(50)).await.unwrap();
    assert_eq!((out.code, out.timed_out, out.text.as_str()), (Some(0), false, "开始\n通过\n"));
    assert!(start.elapsed() < Duration::from_secs(20), "{:?}", start.elapsed());
}

#[tokio::test]
async fn output_before_a_timeout_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(dir.path(), "echo 卡在这里; sleep 60", Duration::from_secs(2)).await.unwrap();
    assert!(out.timed_out);
    assert_eq!(out.text, "卡在这里\n");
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
