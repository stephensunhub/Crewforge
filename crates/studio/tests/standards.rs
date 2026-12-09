//! 规范页读的是项目里已有的文件：约定、通用协议、门禁状态。

use crewforge_store::app::AppData;
use crewforge_store::scaffold::PLAYBOOK_VERSION;
use crewforge_studio::standards;
use std::fs;

#[tokio::test]
async fn shows_project_rules_protocol_and_gates() {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = AppData::open(tmp.path().join("data")).unwrap();
    let company = app.create_company("示例公司", "").unwrap();
    app.set_standards(&company.id, "# 公司规范\n\n- 金额用整数分。\n").unwrap();
    let project = app.create_project(&company.id, "商店", "算退款", &tmp.path().join("shop")).unwrap();

    let view = standards::view(app.root(), &project).await.unwrap();
    let paths: Vec<_> = view.docs.iter().map(|d| (d.group.as_str(), d.path.as_str())).collect();
    assert_eq!(
        paths,
        [
            ("项目约定", "AGENTS.md"),
            ("项目约定", "rules/公司规范.md"),
            ("通用协议", "agent-playbook/core.md"),
            ("通用协议", "agent-playbook/playbooks/standards.md"),
        ]
    );
    assert_eq!(view.version, PLAYBOOK_VERSION);
    assert_eq!(view.problem, "");
    assert_eq!(view.gates.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["unit", "arch", "guard", "e2e", "ci"]);
    assert!(view.gates.iter().all(|g| g.status == "待定" && !g.note.is_empty()), "{:?}", view.gates);

    // 指到仓库外的规则文件不读
    fs::write(tmp.path().join("外面.md"), "不该看到").unwrap();
    std::os::unix::fs::symlink(tmp.path().join("外面.md"), project.path.join("rules/外链.md")).unwrap();
    fs::write(
        project.path.join("quality-gates.json"),
        r#"{"gates":{"unit":{"status":"已接入","command":"cargo test"},"arch":{"status":"不适用","reason":"单模块"}},
            "skips":[{"path":"tests/a.rs","reason":"环境没好","owner":"甲","until":"2027-01-01"}]}"#,
    )
    .unwrap();
    let view = standards::view(app.root(), &project).await.unwrap();
    assert!(view.docs.iter().all(|d| d.path != "rules/外链.md"));
    assert_eq!((view.gates[0].status.as_str(), view.gates[0].note.as_str()), ("已接入", "cargo test"));
    assert_eq!(view.gates[1].note, "单模块");
    assert_eq!(view.gates[2].status, "", "没写结论就留空");
    assert_eq!((view.skips[0].path.as_str(), view.skips[0].until.as_str()), ("tests/a.rs", "2027-01-01"));

    fs::write(project.path.join("quality-gates.json"), "{").unwrap();
    let view = standards::view(app.root(), &project).await.unwrap();
    assert!(view.problem.contains("不是合法的 JSON") && view.gates.is_empty(), "{}", view.problem);
}

#[tokio::test]
async fn structure_check_runs_the_projects_own_script_and_reports_problems() {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = AppData::open(tmp.path().join("data")).unwrap();
    let company = app.create_company("示例公司", "").unwrap();
    let project = app.create_project(&company.id, "商店", "算退款", &tmp.path().join("shop")).unwrap();

    let found = standards::view(app.root(), &project).await.unwrap().structure;
    assert!(found.ran && found.ok && found.problems.is_empty() && !found.outdated, "{found:?}");
    assert_eq!(found.version, found.builtin);

    // 设计没有同名需求、总体设计缺小节：脚本报出来
    fs::create_dir_all(project.path.join("docs/设计")).unwrap();
    fs::write(project.path.join("docs/设计/009-孤儿.md"), "# 设计\n").unwrap();
    fs::create_dir_all(project.path.join("docs/技术设计")).unwrap();
    fs::write(project.path.join("docs/技术设计/总体设计.md"), "# 总体设计\n\n## 目标与约束\n\n给谁用。\n").unwrap();
    let found = standards::view(app.root(), &project).await.unwrap().structure;
    assert!(found.ran && !found.ok, "{found:?}");
    assert!(found.problems.iter().any(|p| p.contains("009-孤儿.md") && p.contains("同名的需求")), "{:?}", found.problems);
    assert!(found.problems.iter().any(|p| p.contains("缺少“## 技术栈”一节")), "{:?}", found.problems);

    // 旧版框架副本没有这个脚本：不假装通过，说明原因
    fs::remove_file(project.path.join("agent-playbook/scripts/check_links.py")).unwrap();
    let record = fs::read_to_string(project.path.join("docs/接入记录.md")).unwrap();
    fs::write(project.path.join("docs/接入记录.md"), record.replace(&format!("框架版本：{}", found.builtin), "框架版本：0.9")).unwrap();
    let found = standards::view(app.root(), &project).await.unwrap().structure;
    assert!(!found.ran && !found.ok && found.outdated && found.version == "0.9", "{found:?}");
    assert!(found.note.contains("没有 check_links.py") && found.note.contains("0.9"), "{}", found.note);
}
