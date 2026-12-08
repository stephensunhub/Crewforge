//! `crewforge v2` 的建公司、项目、需求；不能碰旧版数据库。按角色执行由 studio 的测试覆盖。

use std::process::Command;

#[test]
fn v2_commands_create_files_without_touching_the_old_database() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let shop = tmp.path().join("shop");
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_crewforge")).env("CREWFORGE_HOME", &home).arg("v2").args(args).output().unwrap();
        (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr))
    };
    for args in [
        vec!["company", "add", "公司"],
        vec!["project", "add", "公司", "小店", shop.to_str().unwrap(), "算退款"],
        vec!["req", "add", "小店", "退款", "M", "能退款"],
    ] {
        let (ok, text) = run(&args);
        assert!(ok, "{args:?}: {text}");
    }
    assert!(shop.join("docs/需求/001-退款.md").is_file());
    assert!(home.join("v2/projects.toml").is_file());
    assert!(!home.join("crewforge.db").exists());
    let log = Command::new("git").current_dir(&shop).args(["status", "--porcelain"]).output().unwrap();
    assert!(log.stdout.is_empty(), "需求文件应已提交");

    let (ok, text) = run(&["run", "小店", "001", "经理", "做点什么"]);
    assert!(!ok && text.contains("没有这个角色"), "{text}");
}
