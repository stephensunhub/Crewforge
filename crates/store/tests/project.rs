//! 第 1 步的完成标准：不用数据库建公司和项目；新项目的检查能运行；改代码不改文档会失败（合并前）。
//! 用真实的 git 和 python3。

use crewforge_store::app::AppData;
use crewforge_store::repo::{NewRequirement, Repo, TaskState};
use std::path::{Path, PathBuf};
use std::process::Command;

struct Fixture {
    _tmp: tempfile::TempDir,
    data: PathBuf,
    project: PathBuf,
}

fn new_project(standards: &str) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let project = tmp.path().join("shop");
    let mut app = AppData::open(&data).unwrap();
    let company = app.create_company("示例公司", "做演示").unwrap();
    if !standards.is_empty() {
        app.set_standards(&company.id, standards).unwrap();
    }
    app.create_project(&company.id, "商店", "卖东西的小程序", &project).unwrap();
    Fixture { _tmp: tmp, data, project }
}

/// 返回 (是否成功, 输出)。不读本机的 git 配置，避免个人设置影响结果。
fn run(dir: &Path, program: &str, args: &[&str]) -> (bool, String) {
    let out = Command::new(program)
        .current_dir(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.test")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.test")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    (out.status.success(), text)
}

#[track_caller]
fn ok(dir: &Path, program: &str, args: &[&str]) -> String {
    let (success, text) = run(dir, program, args);
    assert!(success, "{program} {args:?} 失败：\n{text}");
    text
}

#[track_caller]
fn fails(dir: &Path, program: &str, args: &[&str], expect: &str) {
    let (success, text) = run(dir, program, args);
    assert!(!success, "{program} {args:?} 本应失败：\n{text}");
    assert!(text.contains(expect), "输出里没有“{expect}”：\n{text}");
}

fn write(dir: &Path, path: &str, content: &str) {
    let path = dir.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

#[test]
fn company_and_project_live_in_plain_files() {
    let f = new_project("# 公司规范\n\n- 提交信息用中文。\n");
    let app = AppData::open(&f.data).unwrap();
    assert_eq!(app.companies().unwrap()[0].name, "示例公司");
    assert_eq!(app.projects().unwrap()[0].path, f.project);
    let kinds: Vec<String> = app.events().unwrap().events.into_iter().map(|e| e.kind).collect();
    assert_eq!(kinds, ["company_created", "project_created"]);
    assert!(std::fs::read_dir(&f.data).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".db")));

    // 手改清单后重新读取
    let toml = f.data.join("companies.toml");
    let text = std::fs::read_to_string(&toml).unwrap().replace("示例公司", "改名公司");
    std::fs::write(&toml, text).unwrap();
    assert_eq!(app.companies().unwrap()[0].name, "改名公司");

    for path in [
        "AGENTS.md", "CLAUDE.md", "docs/范围.md", "docs/接入记录.md", "agent-playbook/core.md",
        "agent-playbook/scripts/check_knowledge.py", "scripts/check", "agent-playbook/scripts/check_links.py", "agent-playbook/playbooks/spec.md", "rules/公司规范.md",
    ] {
        assert!(f.project.join(path).is_file(), "缺少 {path}");
    }
    assert!(f.project.join(".claude/rules/公司规范.md").is_file(), "软链应指向 rules/");
    let entry = std::fs::read_to_string(f.project.join("AGENTS.md")).unwrap();
    assert!(entry.contains("(rules/公司规范.md)"), "{entry}");
    assert!(!f.project.join("docs/需求").exists(), "没有内容的目录不创建");
    assert_eq!(ok(&f.project, "git", &["status", "--porcelain"]), "");
    assert_eq!(ok(&f.project, "git", &["config", "core.hooksPath"]).trim(), ".githooks");
}

#[test]
fn bad_input_is_refused() {
    let f = new_project("");
    assert!(!f.project.join("rules").exists());
    let entry = std::fs::read_to_string(f.project.join("AGENTS.md")).unwrap();
    assert!(!entry.contains("公司规范") && !entry.contains("{{"), "{entry}");
    let mut app = AppData::open(&f.data).unwrap();
    let company = app.companies().unwrap().remove(0);
    assert!(app.create_company("示例公司", "").is_err());
    assert!(app.create_project(&company.id, "又一个", "", &f.project).is_err(), "路径已登记");
    let occupied = f.data.parent().unwrap().join("occupied");
    write(&occupied, "keep.txt", "原有内容");
    assert!(app.create_project(&company.id, "又一个", "", &occupied).is_err(), "目录非空");
    assert!(!occupied.join("AGENTS.md").exists());
    assert!(app.set_standards(&company.id, &"一行\n".repeat(101)).is_err(), "超出规则文件预算");
    assert_eq!(app.projects().unwrap().len(), 1);
}

#[test]
fn half_written_event_line_is_skipped() {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = AppData::open(tmp.path()).unwrap();
    app.append_event("a", None, serde_json::Value::Null).unwrap();
    // 残行断在汉字中间
    let path = tmp.path().join("events.jsonl");
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.extend_from_slice(b"{\"at\":1,\"kind\":\"\xe4\xb8");
    std::fs::write(&path, bytes).unwrap();
    app.append_event("b", None, serde_json::Value::Null).unwrap();
    let read = app.events().unwrap();
    assert_eq!(read.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(), ["a", "b"]);
    assert_eq!(read.skipped, 1);
}

#[test]
fn new_project_check_runs() {
    let f = new_project("# 公司规范\n\n- 提交信息用中文。\n");
    let out = ok(&f.project, "scripts/check", &[]);
    assert!(out.contains("链接检查"), "{out}");
    ok(&f.project, "scripts/verify", &["HEAD"]);
}

#[test]
fn framework_copy_passes_its_own_tests() {
    let f = new_project("");
    ok(&f.project, "python3", &["-B", "-m", "unittest", "discover", "-s", "agent-playbook/scripts"]);
}

#[test]
fn code_without_unit_gate_fails_check() {
    let f = new_project("");
    write(&f.project, "src/pay.py", "def pay():\n    return 1\n");
    fails(&f.project, "scripts/check", &[], "单元测试门禁还是待定");
}

#[test]
fn changing_mapped_code_without_docs_fails_alignment() {
    let f = new_project("");
    let root = &f.project;
    write(root, "src/pay.py", "LIMIT_DAYS = 7\n");
    write(root, "docs/技术设计/支付.md", "# 支付\n\n超过 7 天不可退款。\n");
    let map = std::fs::read_to_string(root.join("knowledge-map.json")).unwrap().replacen(
        "\"map\": []",
        "\"map\": [\n    { \"name\": \"支付\", \"code\": [\"src/*\"], \"docs\": [\"docs/技术设计/支付.md\"] }]",
        1,
    );
    write(root, "knowledge-map.json", &map);
    ok(root, "git", &["add", "-A"]);
    ok(root, "git", &["commit", "-q", "-m", "加支付"]);

    ok(root, "git", &["switch", "-q", "-c", "work"]);

    write(root, "src/pay.py", "LIMIT_DAYS = 30\n");
    let align = ["agent-playbook/scripts/check_knowledge.py", "--changed", "main"];
    fails(root, "python3", &align, "对应文档未改");
    // 提交不拦对齐，合并前的 verify 拦
    ok(root, "git", &["add", "-A"]);
    ok(root, "git", &["commit", "-q", "-m", "改期限"]);
    fails(root, "python3", &align, "对应文档未改");

    write(root, "docs/技术设计/支付.md", "# 支付\n\n超过 30 天不可退款。\n");
    ok(root, "python3", &align);
}

/// spec 流程：设计先提交，实现后提交，不需要豁免。
#[test]
fn design_committed_before_code_needs_no_waiver() {
    let f = new_project("");
    let root = &f.project;
    let map = std::fs::read_to_string(root.join("knowledge-map.json")).unwrap().replacen(
        "\"map\": []",
        "\"map\": [\n    { \"name\": \"支付\", \"code\": [\"src/*\"], \"docs\": [\"docs/技术设计/支付.md\"] }]",
        1,
    );
    write(root, "knowledge-map.json", &map);
    let gates = std::fs::read_to_string(root.join("quality-gates.json")).unwrap().replace(
        r#""unit": { "status": "待定", "due": "第一段业务逻辑完成时" }"#,
        r#""unit": { "status": "不适用", "reason": "本测试只看对齐检查" }"#,
    );
    write(root, "quality-gates.json", &gates);
    ok(root, "git", &["commit", "-q", "-a", "-m", "登记对应关系"]);
    ok(root, "git", &["switch", "-q", "-c", "work"]);
    write(root, "docs/技术设计/支付.md", "# 支付\n\n超过 7 天不可退款。\n");
    ok(root, "git", &["add", "-A"]);
    ok(root, "git", &["commit", "-q", "-m", "设计"]);
    write(root, "src/pay.py", "LIMIT_DAYS = 7\n");
    ok(root, "git", &["add", "-A"]);
    ok(root, "git", &["commit", "-q", "-m", "实现"]);
    ok(root, "scripts/verify", &["main"]);
}

/// hook 仍然跑规则守卫。
#[test]
fn commit_hook_still_blocks_skipped_tests() {
    let f = new_project("");
    let root = &f.project;
    write(root, "tests/test_pay.py", "import unittest\n\n@unittest.skip(\"x\")\ndef test_pay():\n    pass\n");
    ok(root, "git", &["add", "-A"]);
    fails(root, "git", &["commit", "-q", "-m", "加测试"], "新增了跳过");
}

/// Rust 写出的文件要能过项目里的链接检查。
#[test]
fn written_documents_pass_link_check_and_broken_links_fail() {
    let f = new_project("");
    let root = &f.project;
    let repo = Repo::open(root).unwrap();
    let case_id = "C-退款-001";
    write(root, "docs/用例/退款.md", "# 退款\n\n## C-退款-001 7 天内可退款\n类型：集成　验证：自动　需求：001\n\n当订单支付不超过 7 天时，系统应当允许申请退款。\n");
    repo.create_requirement(&NewRequirement { name: "退款".into(), level: "M".into(), ..Default::default() }).unwrap();
    repo.set_requirement_changes("001", &[], &[case_id.to_string()]).unwrap();
    write(root, "docs/任务/001-退款.md", "# 001 退款 任务\n\n- [ ] 001-1 申请退款（C-退款-001）\n\n## 进度\n");
    repo.set_task_state("001-1", TaskState::Done, None).unwrap();
    write(root, "docs/bug/B001-超期仍可退款.md", "# B001 超期仍可退款\n用例：C-退款-001\n状态：未修复\n\n## 现象\n\n第 8 天还能申请。\n");
    write(root, "docs/业务地图.md", "# 业务地图\n\n## 功能\n\n- 订单\n  - 退款 → [用例](用例/退款.md)\n\n`[示例](不存在.md)`\n");
    ok(root, "scripts/check", &[]);

    let links = ["agent-playbook/scripts/check_links.py"];
    write(root, "docs/业务地图.md", "# 业务地图\n\n- 退款 → [用例](用例/没有.md)\n");
    fails(root, "python3", &links, "链接指向不存在的文件");
    write(root, "docs/业务地图.md", "# 业务地图\n\n- 退款 C-退款-009 的规则\n");
    fails(root, "python3", &links, "引用的用例不存在：C-退款-009");
    write(root, "docs/业务地图.md", "# 业务地图\n\n| 功能 | 现状 |\n");
    fails(root, "python3", &links, "docs/业务地图.md 格式认不出");
    std::fs::remove_file(root.join("docs/业务地图.md")).unwrap();
    write(root, "docs/技术地图.md", "# 技术地图\n\n| 模块 | 职责 |\n|---|---|\n");
    fails(root, "python3", &links, "docs/技术地图.md 格式认不出");
    write(root, "docs/技术地图.md", "# 技术地图\n\n| 模块 | 负责 | 不负责 | 允许依赖 |\n|---|---|---|---|\n");
    ok(root, "python3", &links);
    std::fs::remove_file(root.join("docs/技术地图.md")).unwrap();

    write(root, "docs/bug/B002-没写用例.md", "# B002 没写用例\n状态：未修复\n");
    fails(root, "python3", &links, "没有写它对应的用例");
    std::fs::remove_file(root.join("docs/bug/B002-没写用例.md")).unwrap();

    write(root, "docs/用例/缺类型.md", "# 缺类型\n\n## C-缺-001 没写类型\n\n需求：001\n");
    fails(root, "python3", &links, "标题下一行要写");
    std::fs::remove_file(root.join("docs/用例/缺类型.md")).unwrap();

    write(root, "docs/任务/007-孤儿.md", "# 007 孤儿\n");
    fails(root, "python3", &links, "没有编号 007 的需求文件");
    std::fs::remove_file(root.join("docs/任务/007-孤儿.md")).unwrap();

    write(root, "docs/用例/重复.md", &format!("# 重复\n\n## {} 又一条\n类型：单元　验证：人工\n", case_id));
    fails(root, "python3", &links, "重复");
    assert!(repo.cases().is_err());
}

/// 公司和项目的基础资料属于 Crewforge：能改能删，只动 Crewforge 的数据，不动项目仓库。
#[test]
fn companies_and_projects_can_be_edited_and_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = AppData::open(tmp.path().join("data")).unwrap();
    let a = app.create_company("甲公司", "做电商").unwrap();
    let b = app.create_company("乙公司", "").unwrap();
    app.set_standards(&a.id, "提交信息用中文").unwrap();

    // 新建项目时的边界写进项目第一版 docs/范围.md
    let path = tmp.path().join("shop");
    let project = app.create_project_with_scope(&a.id, "商店", "卖东西", "做：下单、退款\n\n不做：物流", &path).unwrap();
    let scope_doc = std::fs::read_to_string(path.join("docs/范围.md")).unwrap();
    assert!(scope_doc.contains("目标用户与问题：卖东西") && scope_doc.contains("做：下单、退款") && scope_doc.contains("不做：物流"), "{scope_doc}");
    let plain = app.create_project(&b.id, "官网", "", &tmp.path().join("site")).unwrap();
    assert!(std::fs::read_to_string(tmp.path().join("site/docs/范围.md")).unwrap().contains("做：待补充"), "没填边界写待补充");

    // 改公司：重名拦住
    assert!(app.update_company(&b.id, "甲公司", "").is_err());
    let renamed = app.update_company(&a.id, "甲集团", "做电商和物流").unwrap();
    assert_eq!((renamed.name.as_str(), renamed.description.as_str()), ("甲集团", "做电商和物流"));
    assert_eq!(app.companies().unwrap().iter().find(|c| c.id == a.id).unwrap().name, "甲集团");

    // 改项目：名称、简介、边界、所属公司；项目里的文档不动
    let updated = app.update_project(&project.id, "商城", "卖更多东西", "做：下单\n\n不做：退款", &b.id).unwrap();
    assert_eq!((updated.name.as_str(), updated.description.as_str(), updated.scope.as_str(), updated.company_id.as_str()), ("商城", "卖更多东西", "做：下单\n\n不做：退款", b.id.as_str()));
    assert_eq!(std::fs::read_to_string(path.join("docs/范围.md")).unwrap(), scope_doc, "只改 Crewforge 的数据");
    assert!(app.update_project(&project.id, " ", "", "", &b.id).is_err(), "名称不能为空");
    assert!(app.update_project(&project.id, "商城", "", "", "不存在").is_err(), "公司要存在");

    // 删公司：名下还有项目不能删
    let err = app.delete_company(&b.id).unwrap_err().to_string();
    assert!(err.contains("名下还有项目") && err.contains("商城") && err.contains("官网"), "{err}");
    app.delete_company(&a.id).unwrap();
    assert!(app.companies().unwrap().iter().all(|c| c.id != a.id));
    assert!(!tmp.path().join("data/companies").join(&a.id).exists(), "公司规范一起删");

    // 删项目：只删登记，仓库不动
    app.delete_project(&plain.id).unwrap();
    assert!(app.projects().unwrap().iter().all(|p| p.id != plain.id));
    assert!(tmp.path().join("site/.git").exists(), "仓库不动");
    assert!(app.delete_project(&plain.id).is_err());
}

#[test]
fn an_existing_gitignore_that_is_not_utf8_keeps_every_byte() {
    let dir = tempfile::tempdir().unwrap();
    // GBK 的“# 依赖”，结尾没有换行
    let old = b"# \xd2\xc0\xc0\xb5\nnode_modules/\n.DS_Store".to_vec();
    std::fs::write(dir.path().join(".gitignore"), &old).unwrap();
    crewforge_store::scaffold::adopt(dir.path(), "商店", "", "", "", false).unwrap();
    let now = std::fs::read(dir.path().join(".gitignore")).unwrap();
    assert!(now.starts_with(&old));
    assert_eq!(&now[old.len()..], b"\n__pycache__/\n", "只追加缺的行");
}
