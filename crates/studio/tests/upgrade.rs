//! 升级项目里的框架副本：单独分支上换新版，看过再合并；不经过模型。

use crewforge_store::app::{AppData, Project};
use crewforge_store::scaffold::PLAYBOOK_VERSION;
use crewforge_studio::{standards, upgrade};
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").current_dir(dir).args(["-c", "core.quotepath=false"]).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn project() -> (tempfile::TempDir, AppData, Project) {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = AppData::open(tmp.path().join("data")).unwrap();
    let company = app.create_company("公司", "").unwrap();
    let project = app.create_project(&company.id, "商店", "算退款", &tmp.path().join("shop")).unwrap();
    require_trailer(&project.path);
    (tmp, app, project)
}

/// 把新建的项目改成旧版的样子：版本 0.9、缺检查脚本和 spec 规范、入口文档没有新约定、scripts/check 没有链接检查。
fn make_old(project: &Project) {
    let dir = &project.path;
    let record = std::fs::read_to_string(dir.join("docs/接入记录.md")).unwrap();
    std::fs::write(dir.join("docs/接入记录.md"), record.replace(&format!("框架版本：{PLAYBOOK_VERSION}"), "框架版本：0.9")).unwrap();
    std::fs::remove_file(dir.join("agent-playbook/scripts/check_links.py")).unwrap();
    std::fs::write(dir.join("agent-playbook/playbooks/spec.md"), "旧版\n").unwrap();
    let entry: String = std::fs::read_to_string(dir.join("AGENTS.md")).unwrap().lines().filter(|l| !l.contains("总体设计") && !l.contains("docs/设计/")).map(|l| format!("{l}\n")).collect();
    std::fs::write(dir.join("AGENTS.md"), entry).unwrap();
    let check: String = std::fs::read_to_string(dir.join("scripts/check")).unwrap().lines().filter(|l| !l.contains("check_links.py")).map(|l| format!("{l}\n")).collect();
    std::fs::write(dir.join("scripts/check"), check).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--no-verify", "-m", "模拟旧版"]);
}

/// 有的项目用自己的提交检查要求署名行（导入真实项目时遇到过）。每个夹具都带上它：
/// Crewforge 的任何一处提交或合并忘了署名，对应的测试就会失败。
fn require_trailer(dir: &Path) {
    let hook = dir.join(".githooks/commit-msg");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let old = std::fs::read_to_string(&hook).unwrap_or_else(|_| "#!/bin/sh\nset -eu\n".into());
    let rule = "case \"$(git var GIT_COMMITTER_IDENT)\" in *@crewforge.local*) grep -qE '^Co-Authored-By: .+ <.+>' \"$1\" || { echo '缺少 Co-Authored-By 行' >&2; exit 1; } ;; esac\n";
    std::fs::write(&hook, old + rule).unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    for args in [&["add", ".githooks"][..], &["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "commit", "-q", "--no-verify", "-m", "提交检查"], &["config", "core.hooksPath", ".githooks"]] {
        assert!(std::process::Command::new("git").current_dir(dir).args(args).status().unwrap().success());
    }
}

#[tokio::test]
async fn an_old_copy_is_upgraded_on_a_branch_and_merged_after_review() {
    let (_tmp, mut app, project) = project();
    make_old(&project);
    let old = upgrade::view(&app, &project).await.unwrap();
    assert!(old.outdated && old.version == "0.9" && old.files.is_empty(), "{old:?}");
    // 升级前结构自检跑不了
    assert!(!standards::view(app.root(), &project).await.unwrap().structure.ran);

    upgrade::prepare(&mut app, &project).await.unwrap();
    let view = upgrade::view(&app, &project).await.unwrap();
    for path in ["agent-playbook/scripts/check_links.py", "agent-playbook/playbooks/spec.md", "docs/接入记录.md", "AGENTS.md", "scripts/check"] {
        assert!(view.files.contains(&path.to_string()), "{path} 不在改动里：{:?}", view.files);
    }
    assert!(view.diff.contains("框架版本：0.9") && view.diff.contains(&format!("框架版本：{PLAYBOOK_VERSION}")), "{}", view.diff);
    assert!(view.problems.is_empty(), "新项目没有结构问题：{:?}", view.problems);
    // 批准之前主分支原样
    assert!(!project.path.join("agent-playbook/scripts/check_links.py").exists());
    assert_eq!(git(&project.path, &["status", "--porcelain"]), "");

    upgrade::accept(&mut app, &project).await.unwrap();
    let dir = &project.path;
    assert!(dir.join("agent-playbook/scripts/check_links.py").is_file());
    assert!(std::fs::read_to_string(dir.join("docs/接入记录.md")).unwrap().contains(&format!("框架版本：{PLAYBOOK_VERSION}")));
    let entry = std::fs::read_to_string(dir.join("AGENTS.md")).unwrap();
    assert!(entry.contains("- 总体设计 docs/技术设计/总体设计.md") && entry.contains("每个需求只有一份设计"), "{entry}");
    assert!(entry.find("每个需求只有一份设计").unwrap() < entry.find("## 项目记忆").unwrap(), "补在项目记忆之前");
    assert!(std::fs::read_to_string(dir.join("scripts/check")).unwrap().contains("check_links.py"));
    assert!(upgrade::view(&app, &project).await.unwrap().files.is_empty());
    // 升级后结构自检能跑了，通过
    let structure = standards::view(app.root(), &project).await.unwrap().structure;
    assert!(structure.ran && structure.ok && !structure.outdated, "{structure:?}");
    // 项目自己的检查入口也通过
    let check = Command::new("sh").current_dir(dir).arg("scripts/check").output().unwrap();
    assert!(check.status.success(), "{}{}", String::from_utf8_lossy(&check.stdout), String::from_utf8_lossy(&check.stderr));
    // 已经是新版：不再升级，也不会重复补约定
    assert!(upgrade::prepare(&mut app, &project).await.unwrap_err().to_string().contains("没有要升级的"));
}

#[tokio::test]
async fn the_upgrade_reports_structure_problems_that_were_already_there() {
    let (_tmp, mut app, project) = project();
    make_old(&project);
    // 设计文件没有同名需求：旧项目里可能早就有，升级后新检查会报出来，但不拦合并
    std::fs::create_dir_all(project.path.join("docs/设计")).unwrap();
    std::fs::write(project.path.join("docs/设计/009-孤儿.md"), "# 设计\n").unwrap();
    git(&project.path, &["add", "-A"]);
    git(&project.path, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--no-verify", "-m", "孤儿设计"]);
    upgrade::prepare(&mut app, &project).await.unwrap();
    let view = upgrade::view(&app, &project).await.unwrap();
    assert!(view.problems.iter().any(|p| p.contains("009-孤儿.md")), "{:?}", view.problems);
    upgrade::accept(&mut app, &project).await.unwrap();
}

#[tokio::test]
async fn discarding_drops_the_upgrade_and_preparing_again_starts_over() {
    let (_tmp, mut app, project) = project();
    assert!(upgrade::discard(&mut app, &project).await.is_err(), "没有升级可放弃");
    make_old(&project);
    upgrade::prepare(&mut app, &project).await.unwrap();
    assert!(!upgrade::view(&app, &project).await.unwrap().files.is_empty());
    upgrade::discard(&mut app, &project).await.unwrap();
    assert!(upgrade::view(&app, &project).await.unwrap().files.is_empty());
    assert!(!project.path.join("agent-playbook/scripts/check_links.py").exists());
    // 再准备一次，得到同样的结果，不会叠加
    upgrade::prepare(&mut app, &project).await.unwrap();
    upgrade::prepare(&mut app, &project).await.unwrap();
    assert!(upgrade::view(&app, &project).await.unwrap().files.contains(&"agent-playbook/scripts/check_links.py".to_string()));
}

#[tokio::test]
async fn a_project_without_a_playbook_directory_is_refused() {
    let (_tmp, mut app, project) = project();
    std::fs::remove_dir_all(project.path.join("agent-playbook")).unwrap();
    assert!(upgrade::prepare(&mut app, &project).await.unwrap_err().to_string().contains("不是按框架接入"));
}

#[tokio::test]
async fn local_copies_of_the_check_scripts_are_replaced_by_the_framework_ones() {
    let (_tmp, mut app, project) = project();
    make_old(&project);
    // 更早的写法：检查脚本放在项目自己的 scripts/ 下，scripts/check 调它们，知识地图登记了它们
    let dir = &project.path;
    std::fs::write(dir.join("scripts/check_links.py"), "#!/usr/bin/env python3\nprint('旧的本地链接检查')\n").unwrap();
    std::fs::write(dir.join("scripts/check_unit_gate.py"), "#!/usr/bin/env python3\nprint('旧的本地单测门禁')\n").unwrap();
    let check = std::fs::read_to_string(dir.join("scripts/check")).unwrap().replace("python3 agent-playbook/scripts/check_unit_gate.py", "python3 scripts/check_unit_gate.py");
    std::fs::write(dir.join("scripts/check"), format!("{check}python3 scripts/check_links.py\n")).unwrap();
    let map = std::fs::read_to_string(dir.join("knowledge-map.json")).unwrap().replacen(
        "\"map\": []",
        "\"map\": [{ \"name\": \"检查脚本\", \"code\": [\"scripts/check_links.py\", \"scripts/check_unit_gate.py\"], \"docs\": [], \"reason\": \"脚本开头的说明就是文档\" }]",
        1,
    );
    std::fs::write(dir.join("knowledge-map.json"), map).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--no-verify", "-m", "旧布局"]);

    upgrade::prepare(&mut app, &project).await.unwrap();
    let view = upgrade::view(&app, &project).await.unwrap();
    assert!(view.files.contains(&"scripts/check_links.py".to_string()) && view.files.contains(&"knowledge-map.json".to_string()), "{:?}", view.files);
    upgrade::accept(&mut app, &project).await.unwrap();
    assert!(!dir.join("scripts/check_links.py").exists() && !dir.join("scripts/check_unit_gate.py").exists());
    let check = std::fs::read_to_string(dir.join("scripts/check")).unwrap();
    assert!(!check.contains("python3 scripts/check_") && check.contains("python3 agent-playbook/scripts/check_links.py") && check.contains("python3 agent-playbook/scripts/check_unit_gate.py"), "{check}");
    let map = std::fs::read_to_string(dir.join("knowledge-map.json")).unwrap();
    assert!(!map.contains("check_links") && !map.contains("检查脚本"), "登记要去掉：{map}");
    let ran = Command::new("sh").current_dir(dir).arg("scripts/check").output().unwrap();
    assert!(ran.status.success(), "{}{}", String::from_utf8_lossy(&ran.stdout), String::from_utf8_lossy(&ran.stderr));
}
