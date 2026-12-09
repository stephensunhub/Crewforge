//! 第 4 步的完成标准：测试没失败被退回、开发改测试被拦、正常合并。假 CLI；git、python、项目检查用真的。

use crewforge_engine::provider::claude::{AgentEvent, ApprovalRequest, Decision};
use crewforge_store::app::{AppData, Project};
use crewforge_store::repo::{NewRequirement, NewTask, Repo, TaskState};
use crewforge_studio::flow::{self, Observer};
use crewforge_studio::role::Role;
use crewforge_studio::session::Approver;
use crewforge_studio::{auto, docs, implement, maps, prepare};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

struct Deny;
impl Approver for Deny {
    async fn ask(&self, _: Role, _: &ApprovalRequest, _: &str) -> Decision {
        Decision::Deny("不允许".into())
    }
}
struct Quiet;
impl Observer for Quiet {
    fn event(&self, _: Role, _: &AgentEvent) {}
    fn changed(&self) {}
}

struct Fixture {
    tmp: tempfile::TempDir,
    app: AppData,
    project: Project,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").current_dir(dir).args(["-c", "core.quotepath=false"]).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write(dir: &Path, path: &str, content: &str) {
    let path = dir.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

const TEST: &str = "\
\"\"\"C-退款-001\"\"\"
import os, sys, unittest
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


class T(unittest.TestCase):
    def test_refund(self):
        from src.a import f
        self.assertEqual(f(), 1)
";
const PASSING_TEST: &str = "\"\"\"C-退款-001\"\"\"\nimport unittest\n\n\nclass T(unittest.TestCase):\n    def test_nothing(self):\n        pass\n";
const SMOKE: &str = "import unittest\n\n\nclass Smoke(unittest.TestCase):\n    def test_ok(self):\n        pass\n";
const COMMAND: &str = "python3 -B -m unittest discover -s tests";

const WRITE_TEST: &str = "mkdir -p tests; cp \"$T/test.py\" tests/test_a.py";
const IMPLEMENT: &str = "mkdir -p src; printf 'def f():\\n    return 1\\n' > src/a.py";

/// 接好单元测试门禁、检查脚本和对应关系。
fn wire(dir: &Path) {
    let gates = std::fs::read_to_string(dir.join("quality-gates.json")).unwrap().replace(
        r#""unit": { "status": "待定", "due": "第一段业务逻辑完成时" }"#,
        &format!(r#""unit": {{ "status": "已接入", "command": "{COMMAND}", "entry": "scripts/check", "count_pattern": "Ran (\\d+) tests?", "injection": "测试夹具" }}"#),
    );
    write(dir, "quality-gates.json", &gates);
    let check = std::fs::read_to_string(dir.join("scripts/check")).unwrap() + COMMAND + "\n";
    write(dir, "scripts/check", &check);
    let map = std::fs::read_to_string(dir.join("knowledge-map.json")).unwrap().replacen(
        "\"map\": []",
        "\"map\": [\n    { \"name\": \"代码\", \"code\": [\"src/*\", \"tests/*\"], \"docs\": [], \"reason\": \"测试夹具\" }]",
        1,
    );
    write(dir, "knowledge-map.json", &map);
    write(dir, "tests/test_smoke.py", SMOKE);
}

/// 一个批准过、拆好一个任务的需求。
async fn fixture(level: &str, wired: bool) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = AppData::open(tmp.path().join("data")).unwrap();
    let company = app.create_company("公司", "").unwrap();
    let project = app.create_project(&company.id, "商店", "算退款", &tmp.path().join("shop")).unwrap();
    let dir = &project.path;
    if wired {
        wire(dir);
    }
    let repo = Repo::open(dir).unwrap();
    repo.create_requirement(&NewRequirement { name: "退款".into(), level: level.into(), ..Default::default() }).unwrap();
    write(dir, "docs/用例/退款.md", "# 退款\n\n## C-退款-001 可退款\n类型：集成　验证：自动　需求：001\n\n应当允许。\n");
    repo.create_tasks("001", &[NewTask { title: "实现".into(), cases: vec!["C-退款-001".into()], depends: vec![] }]).unwrap();
    repo.set_requirement_status("001", flow::READY).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--no-verify", "-m", "批准过的需求"]);
    write(tmp.path(), "test.py", TEST);
    write(tmp.path(), "passing.py", PASSING_TEST);
    Fixture { tmp, app, project }
}

impl Fixture {
    fn fake(&self, tester: &str, developer: &str, reply: &str) {
        let t = self.tmp.path().display();
        let script = format!(
            "#!/bin/sh\nT='{t}'\nread -r line\necho '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"x\"}}'\n\
             case \"$*\" in\n*你是测试*) {tester} ;;\n*你是开发*) {developer} ;;\n*你是架构师*) case \"$line\" in *我确认*) mkdir -p docs/技术设计; echo '# 技术地图' > docs/技术地图.md; if [ -f \"$T/bad-overall\" ]; then echo '# 总体设计' > docs/技术设计/总体设计.md; else cp \"$T/overall.md\" docs/技术设计/总体设计.md; fi ;; *地图*) if [ -f \"$T/maps.sh\" ]; then . \"$T/maps.sh\"; fi ;; esac ;;\nesac\n\
             echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"{reply}\",\"usage\":{{}}}}'\n"
        );
        let path = self.tmp.path().join("fake");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let toml: String = Role::ALL.iter().map(|r| format!("[{}]\nprogram = \"{}\"\n", r.key(), path.display())).collect();
        std::fs::write(self.app.root().join("roles.toml"), toml).unwrap();
    }

    async fn run(&mut self) -> anyhow::Result<()> {
        implement::run(&mut self.app, &self.project, "001", &Deny, &Quiet).await
    }

    fn view(&self) -> flow::View {
        flow::view(&self.app, &self.project, "001").unwrap()
    }

    fn main_has(&self, path: &str) -> bool {
        self.project.path.join(path).is_file()
    }

    fn runs(&self, role: &str) -> usize {
        self.app.events().unwrap().events.iter().filter(|e| e.kind == "run_started" && e.data["role"] == role).count()
    }
}

#[tokio::test]
async fn normal_task_is_tested_implemented_and_merged() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    let view = f.view();
    assert_eq!((view.summary.status.as_str(), view.error.as_str()), ("完成", ""));
    assert_eq!(view.tasks[0].state, "完成");
    assert!(f.main_has("src/a.py") && f.main_has("tests/test_a.py"));
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]), "");
    assert_eq!(Repo::open(&f.project.path).unwrap().tasks("001").unwrap()[0].state, TaskState::Done);
    assert_eq!((f.runs("tester"), f.runs("developer")), (1, 1));
}

#[tokio::test]
async fn a_test_that_does_not_fail_is_sent_back_then_blocked() {
    let mut f = fixture("M", true).await;
    f.fake("mkdir -p tests; cp \"$T/passing.py\" tests/test_a.py", IMPLEMENT, "完成");
    let error = f.run().await.unwrap_err().to_string();
    assert!(error.contains("测试现在就通过了"), "{error}");
    assert_eq!((f.runs("tester"), f.runs("developer")), (3, 0), "退回重写，开发没开始");
    let view = f.view();
    assert_eq!(view.tasks[0].state, "阻塞");
    assert!(!f.main_has("tests/test_a.py"), "没有合并");

    // 缺用例编号同样退回
    let mut f = fixture("M", true).await;
    f.fake("mkdir -p tests; sed 's/C-退款-001/无编号/' \"$T/test.py\" > tests/test_a.py", IMPLEMENT, "完成");
    assert!(f.run().await.unwrap_err().to_string().contains("找不到编号：C-退款-001"));
}

#[tokio::test]
async fn developer_editing_tests_is_blocked_and_reverted() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, &format!("{IMPLEMENT}; cp \"$T/passing.py\" tests/test_a.py"), "完成");
    let error = f.run().await.unwrap_err().to_string();
    assert!(error.contains("不能改的文件") && error.contains("tests/test_a.py"), "{error}");
    assert_eq!(f.runs("developer"), 3);
    assert!(!f.main_has("src/a.py"), "没有合并");
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, "001");
    assert_eq!(std::fs::read_to_string(worktree.join("tests/test_a.py")).unwrap(), TEST, "测试被还原");
    assert_eq!(git(&worktree, &["status", "--porcelain"]), "", "阻塞时改动已存成提交");

    // 人决定让开发重做
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    implement::unblock(&mut f.app, &f.project, "001", Role::Developer, "别动测试", &Deny, &Quiet).await.unwrap();
    assert_eq!(f.view().summary.status, "完成");
    assert_eq!(f.runs("tester"), 1, "测试不用重写");
}

#[tokio::test]
async fn developer_disputing_the_test_stops_for_a_human_decision() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "测试有误：期望值应当是 2");
    let error = f.run().await.unwrap_err().to_string();
    assert!(error.contains("开发认为测试有误") && error.contains("应当是 2"), "{error}");
    assert!(!f.main_has("src/a.py"));

    f.fake(WRITE_TEST, "true", "完成");
    implement::unblock(&mut f.app, &f.project, "001", Role::Tester, "核对期望值", &Deny, &Quiet).await.unwrap();
    assert_eq!(f.view().summary.status, "完成", "{}", f.view().error);
    assert_eq!(f.runs("tester"), 2);
}

#[tokio::test]
async fn failing_implementation_is_retried_then_blocked() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, "mkdir -p src; printf 'def f():\\n    return 0\\n' > src/a.py", "完成");
    let error = f.run().await.unwrap_err().to_string();
    assert!(error.contains("实现了 3 次仍没通过"), "{error}");
    assert_eq!(f.runs("developer"), 3);
    assert!(!f.main_has("src/a.py"));
}

#[tokio::test]
async fn high_risk_waits_for_a_human_before_merging() {
    let mut f = fixture("高风险", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "待审");
    assert!(!f.main_has("src/a.py"));
    assert!(implement::diff(&f.app, &f.project, "001").await.unwrap().contains("+def f():"));
    implement::accept(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    // 高风险的需求，每个任务之后都要看；唯一的任务看过就收尾
    assert_eq!(f.view().summary.status, "完成", "{}", f.view().error);
    assert!(f.main_has("src/a.py"));
}

#[tokio::test]
async fn missing_test_setup_is_done_first_and_reviewed() {
    let mut f = fixture("M", false).await;
    // 开发搭框架时用事先接好的一份
    let wired = f.tmp.path().join("wired");
    for path in ["quality-gates.json", "knowledge-map.json", "scripts/check"] {
        write(&wired, path, &std::fs::read_to_string(f.project.path.join(path)).unwrap());
    }
    wire(&wired);
    let setup = "cp \"$T/wired/quality-gates.json\" \"$T/wired/knowledge-map.json\" .; cp \"$T/wired/scripts/check\" scripts/check; mkdir -p tests; cp \"$T/wired/tests/test_smoke.py\" tests/";
    f.fake(WRITE_TEST, &format!("case \"$line\" in *还没有单元测试命令*) {setup} ;; *) {IMPLEMENT} ;; esac"), "完成");
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "待审", "{}", f.view().error);
    assert!(!f.main_has("tests/test_smoke.py"), "配置改动等人看");
    assert_eq!(f.runs("tester"), 0);
    implement::accept(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    assert_eq!(f.view().summary.status, "完成", "{}", f.view().error);
    assert!(f.main_has("tests/test_smoke.py") && f.main_has("src/a.py"));
}

#[tokio::test]
async fn discussion_changes_nothing_until_confirmed() {
    let mut f = fixture("M", true).await;
    std::fs::write(f.tmp.path().join("overall.md"), OVERALL_DOC).unwrap();
    f.fake("true", "true", "建议用 Python");
    assert!(!prepare::state(&f.app, &f.project).unwrap().documented);
    assert!(prepare::confirm(&mut f.app, &f.project, &Deny, &Quiet).await.is_err(), "还没讨论过");
    prepare::discuss(&mut f.app, &f.project, "做个命令行小工具", &Deny, &Quiet).await.unwrap();
    prepare::discuss(&mut f.app, &f.project, "不要第三方依赖", &Deny, &Quiet).await.unwrap();
    let state = prepare::state(&f.app, &f.project).unwrap();
    let from: Vec<&str> = state.messages.iter().map(|m| m.from.as_str()).collect();
    assert_eq!(from, ["人", "架构师", "人", "架构师"]);
    assert!(!state.documented);
    // 执行记录里人说的话和架构师的回复按时间排在一起
    let log = crewforge_studio::transcript::read(f.app.root(), &f.project.id, "prepare", 400).unwrap();
    let said: Vec<&str> = log.iter().filter(|e| e.kind == "human").filter_map(|e| e.data["text"].as_str()).collect();
    assert_eq!(said, ["做个命令行小工具", "不要第三方依赖"]);
    assert!(log.iter().position(|e| e.kind == "human").unwrap() < log.iter().position(|e| e.kind == "run_start").unwrap());
    prepare::confirm(&mut f.app, &f.project, &Deny, &Quiet).await.unwrap();
    assert!(prepare::state(&f.app, &f.project).unwrap().documented);
    assert!(f.main_has("docs/技术地图.md"));
    let log = crewforge_studio::transcript::read(f.app.root(), &f.project.id, "prepare", 400).unwrap();
    assert_eq!(log.iter().filter(|e| e.kind == "human").last().and_then(|e| e.data["text"].as_str()), Some("确认，写进文档"));
}

const OVERALL_DOC: &str = "# 总体设计\n\n## 目标与约束\n\n命令行小工具。\n\n## 技术栈\n\n| 项目 | 选型 | 版本 | 原因 |\n|---|---|---|---|\n| 语言 | Python | 3.12 | 够用 |\n\n## 总体架构\n\n单进程。\n\n| 部分 | 类型 | 技术 | 负责 | 依赖 |\n|---|---|---|---|---|\n| cli | 进程 | Python | 全部 | — |\n\n## 外部依赖\n\n无\n";

#[tokio::test]
async fn a_new_project_needs_an_overall_design_before_requirements() {
    let mut f = fixture("M", true).await;
    std::fs::write(f.tmp.path().join("overall.md"), OVERALL_DOC).unwrap();
    f.fake("true", "true", "建议用 Python");
    // 什么都没有的新项目：不能提需求
    assert!(!prepare::state(&f.app, &f.project).unwrap().overall);
    assert!(prepare::ensure_ready(&f.project).is_err());

    // 架构师写出的总体设计格式不对：不合并，说明缺什么
    std::fs::write(f.tmp.path().join("bad-overall"), "").unwrap();
    prepare::discuss(&mut f.app, &f.project, "做个命令行小工具", &Deny, &Quiet).await.unwrap();
    let refused = prepare::confirm(&mut f.app, &f.project, &Deny, &Quiet).await.unwrap_err().to_string();
    assert!(refused.contains("没有合并") && refused.contains("技术栈") && refused.contains("总体架构"), "{refused}");
    assert!(!f.main_has("docs/技术设计/总体设计.md") && !f.main_has("docs/技术地图.md"), "格式不对时什么都没合进主分支");
    assert!(prepare::ensure_ready(&f.project).is_err());

    // 补充意见后写对了：合并，门禁放行
    std::fs::remove_file(f.tmp.path().join("bad-overall")).unwrap();
    prepare::confirm(&mut f.app, &f.project, &Deny, &Quiet).await.unwrap();
    assert!(f.main_has("docs/技术设计/总体设计.md"));
    let state = prepare::state(&f.app, &f.project).unwrap();
    assert!(state.overall && state.documented);
    prepare::ensure_ready(&f.project).unwrap();
}

#[tokio::test]
async fn an_old_project_with_a_tech_map_is_not_blocked() {
    let f = fixture("M", true).await;
    std::fs::create_dir_all(f.project.path.join("docs")).unwrap();
    std::fs::write(f.project.path.join("docs/技术地图.md"), "# 技术地图\n").unwrap();
    prepare::ensure_ready(&f.project).unwrap();
    assert!(!prepare::state(&f.app, &f.project).unwrap().overall, "老项目没有总体设计，界面仍提示可以补写");
}

const MAPS: &str = "mkdir -p docs
printf '# 技术地图\\n\\n| 模块 | 负责 | 不负责 | 允许依赖 |\\n|---|---|---|---|\\n| src | 退款 | 打款 | — |\\n| gone | 不存在 | — | — |\\n' > docs/技术地图.md
printf '# 业务地图\\n\\n## 功能\\n\\n- 订单\\n  - 退款 → [用例](用例/退款.md)\\n' > docs/业务地图.md
";

#[tokio::test]
async fn finished_requirement_updates_the_maps_and_draws_them() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    // 第一次写成认不出的格式，被退回后改对
    write(f.tmp.path(), "maps.sh", &format!("if [ -e \"$T/again\" ]; then\n{MAPS}else\n  touch \"$T/again\"; mkdir -p docs; echo '# 业务地图' > docs/业务地图.md\nfi\n"));
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "完成");
    assert_eq!(f.runs("architect"), 2);
    for path in ["docs/技术地图.md", "docs/图/技术地图.svg", "docs/图/业务地图.svg"] {
        assert!(f.main_has(path), "主分支缺少 {path}");
    }
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]), "", "图已经提交");

    let view = maps::view(&f.project).await.unwrap();
    assert_eq!((view.tech.problem.as_str(), view.business.problem.as_str()), ("", ""));
    assert!(view.cases["用例/退款.md"].contains("C-退款-001"));
    assert_eq!(view.missing.iter().map(|m| m.path.as_str()).collect::<Vec<_>>(), ["gone"]);
    assert!(view.unlisted.is_empty(), "{:?}", view.unlisted);

    // 同一批文件的导图视图：业务（功能 → 用例）、技术（模块、设计）、需求
    let docs = docs::view(&f.app, &f.project).await.unwrap();
    let find = |nodes: &[docs::Node], label: &str| nodes.iter().find(|n| n.label.starts_with(label)).cloned().unwrap_or_else(|| panic!("没有节点 {label}: {nodes:?}"));
    let business = find(&docs.project.children, "业务");
    let case = find(&find(&find(&business.children, "订单").children, "退款").children, "C-退款-001");
    assert!(case.detail.contains("应当允许"), "{}", case.detail);
    let technical = find(&docs.project.children, "技术");
    assert_eq!(find(&find(&technical.children, "模块").children, "gone").note, "仓库里没有");
    let requirement = find(&find(&docs.project.children, "需求").children, "001");
    assert!(requirement.label.ends_with("完成") && requirement.children.len() == 1, "{requirement:?}");
    assert!(docs.files.iter().any(|d| d.path == "docs/业务地图.md" && d.group == "业务地图" && d.map.children[0].label == "订单"));
    assert!(docs.files.iter().any(|d| d.path == "AGENTS.md" && d.group == "项目说明"));
}

#[tokio::test]
async fn unreadable_maps_keep_the_requirement_open() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    write(f.tmp.path(), "maps.sh", "mkdir -p docs; echo '# 业务地图' > docs/业务地图.md\n");
    let error = f.run().await.unwrap_err().to_string();
    assert!(error.contains("地图没更新好"), "{error}");
    assert_eq!(f.view().summary.status, "实施中");
    assert!(f.main_has("src/a.py"), "任务本身已经合并");

    // 改对后继续就完成
    write(f.tmp.path(), "maps.sh", MAPS);
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "完成");
}

/// 开发顺手列了一堆“无需更新”，名称没登记过：不能写进历史，否则之后每次检查都失败。
#[tokio::test]
async fn waivers_with_unknown_names_do_not_block_the_task() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "文档无需更新（决策记录）：没有新增或推翻设计决定");
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "完成");
    assert!(f.view().waivers.is_empty(), "{:?}", f.view().waivers);

    // 登记过的名称照常记下给人看
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "文档无需更新（代码）：只是内部实现，行为没变");
    f.run().await.unwrap();
    assert_eq!(f.view().waivers, ["文档无需更新（代码）：只是内部实现，行为没变"]);
}

struct AutoHost;
impl auto::Hosts for AutoHost {
    type Host = Both;
    fn begin(&self, _: &str) -> Option<Both> {
        Some(Both)
    }
    fn end(&self, _: &str, _: Both) {}
}
struct Both;
impl Approver for Both {
    async fn ask(&self, role: Role, request: &ApprovalRequest, reason: &str) -> Decision {
        Deny.ask(role, request, reason).await
    }
}
impl Observer for Both {
    fn event(&self, _: Role, _: &AgentEvent) {}
    fn changed(&self) {}
}

/// 批准过的需求自动做到完成；调用上限停在任务中途时，已写好的测试不重写。
#[tokio::test]
async fn auto_implements_an_approved_requirement_across_the_call_limit() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    let switch = |f: &Fixture, max_calls| auto::set_config(f.app.root(), &f.project.id, auto::Config { enabled: true, max_calls }).unwrap();
    switch(&f, 1);
    let stop = auto::run(&mut f.app, &f.project, &AutoHost).await.unwrap();
    assert!(stop.reason.contains("1 次调用用完了"), "{}", stop.reason);
    assert_eq!((f.runs("tester"), f.runs("developer")), (1, 0));

    // 人点“继续实施”接着做
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "完成");
    assert_eq!((f.runs("tester"), f.runs("developer")), (1, 1), "测试没有重写");

    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    switch(&f, 0);
    let stop = auto::run(&mut f.app, &f.project, &AutoHost).await.unwrap();
    assert_eq!((stop.reason.as_str(), stop.calls), ("没有未完成的需求", 3));
    assert!(f.main_has("src/a.py"));
}
