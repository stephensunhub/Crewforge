//! 应用退出会影响整个进程（之后不再登记新进程），所以单独一个测试文件、只放一个测试。

use crewforge_engine::proc_registry::{init, register, register_started, terminate_all};
use std::os::unix::process::CommandExt;

fn sleeper() -> std::process::Child {
    std::process::Command::new("sleep").arg("60").process_group(0).spawn().unwrap()
}

#[test]
fn registered_processes_are_terminated_on_exit_and_unregistered_when_done() {
    let d = tempfile::tempdir().unwrap();
    init(d.path());
    // 第一行是写它的应用自己，另外看
    let file = || std::fs::read_to_string(d.path().join("children.pids")).unwrap();
    let recorded = || file().split_once('\n').unwrap().1.to_string();
    assert!(file().starts_with(&format!("app\t{}\t", std::process::id())));

    let mut done = sleeper();
    let guard = register(done.id()).expect("没在退出时可以登记");
    assert!(recorded().starts_with(&format!("{}\t", done.id())) && recorded().ends_with("\tbusy\n"), "正在执行的标出来：{}", recorded());
    drop(guard);
    assert_eq!(recorded(), "", "结束后取消登记");

    let (mut cli, mut service) = (sleeper(), sleeper());
    let guards = (register(cli.id()).unwrap(), register_started(service.id()).unwrap());
    assert!(recorded().lines().any(|l| l.starts_with(&format!("{}\t", service.id()))), "{}", recorded());
    assert_eq!(recorded().lines().filter(|l| l.ends_with("\tbusy")).count(), 1, "常驻的服务不算正在执行");
    assert_eq!(terminate_all(), 2);
    assert!(cli.wait().is_ok() && service.wait().is_ok(), "退出时被终止");
    drop(guards);
    assert_eq!(recorded(), "");

    let mut late = sleeper();
    assert!(register(late.id()).is_none(), "退出中不再登记");
    assert!(late.wait().is_ok(), "并且直接终止");
    assert!(done.try_wait().unwrap().is_none(), "取消登记的不归它管");
    done.kill().unwrap();
    done.wait().unwrap();
}
