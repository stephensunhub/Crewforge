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
    let recorded = || std::fs::read_to_string(d.path().join("children.pids")).unwrap();

    let mut done = sleeper();
    let guard = register(done.id()).expect("没在退出时可以登记");
    assert_eq!(recorded(), format!("{}\n", done.id()));
    drop(guard);
    assert_eq!(recorded(), "", "结束后取消登记");

    let (mut cli, mut service) = (sleeper(), sleeper());
    let guards = (register(cli.id()).unwrap(), register_started(service.id()).unwrap());
    assert!(recorded().lines().any(|l| l.starts_with(&format!("{}\t", service.id()))), "服务另外记启动时间");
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
