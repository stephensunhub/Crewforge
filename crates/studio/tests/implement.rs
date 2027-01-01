//! 第 4 步的完成标准：测试没失败被退回、开发改测试被拦、正常合并。假 CLI；git、python、项目检查用真的。

use crewforge_engine::provider::claude::{AgentEvent, ApprovalRequest, Decision};
use crewforge_store::app::{AppData, Project};
use crewforge_store::repo::{NewRequirement, Repo, TaskState};
use crewforge_studio::flow::{self, Observer};
use crewforge_studio::role::Role;
use crewforge_studio::session::Approver;
use crewforge_studio::{assess, docs, implement, maps};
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
    require_trailer(&project.path);
    let dir = &project.path;
    if wired {
        wire(dir);
    }
    let repo = Repo::open(dir).unwrap();
    repo.create_requirement(&NewRequirement { name: "退款".into(), level: level.into(), ..Default::default() }).unwrap();
    // 用 Python 单元测试验证，声明为单元；测集成层的测试自己改成集成
    write(dir, "docs/用例/退款.md", "# 退款\n\n## C-退款-001 可退款\n类型：单元　验证：自动　需求：001\n\n应当允许。\n");
    write(dir, "docs/任务/001-退款.md", "# 001 退款 任务\n\n- [ ] 001-1 实现（C-退款-001）\n\n## 进度\n");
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
             case \"$*\" in\n*你是测试*) {tester} ;;\n*你是开发*) {developer} ;;\n*你是架构师*) case \"$line\" in *亲自搭*) if [ -f \"$T/scaffold.sh\" ]; then . \"$T/scaffold.sh\"; fi ;; *地图*) if [ -f \"$T/maps.sh\" ]; then . \"$T/maps.sh\"; fi ;; esac ;;\nesac\n\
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

    /// 一路继续到合并：做完任务 → 测试 → 合并。
    async fn finish(&mut self) -> anyhow::Result<()> {
        self.run().await?;
        assert_eq!(self.view().summary.status, "测试", "{}", self.view().error);
        self.run().await?;
        assert_eq!(self.view().summary.status, "待审", "{}", self.view().error);
        implement::accept(&mut self.app, &self.project, "001", &Deny, &Quiet).await
    }

    /// 测试一遍并合并（任务已做完、停在“测试”时）。
    async fn merge(&mut self) -> anyhow::Result<()> {
        self.run().await?;
        implement::accept(&mut self.app, &self.project, "001", &Deny, &Quiet).await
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
async fn normal_task_is_tested_implemented_and_merged() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "测试", "做完任务停在测试，没有合并");
    assert!(!f.main_has("src/a.py"));
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "待审");
    implement::accept(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    let view = f.view();
    assert_eq!((view.summary.status.as_str(), view.error.as_str()), ("完成", ""));
    assert_eq!(view.tasks[0].state, "完成");
    assert!(f.main_has("src/a.py") && f.main_has("tests/test_a.py"));
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]), "");
    assert_eq!(Repo::open(&f.project.path).unwrap().tasks("001").unwrap()[0].state, TaskState::Done);
    assert_eq!((f.runs("tester"), f.runs("developer")), (1, 1));
    assert_eq!(new_test_checks(&f), [(false, "must".into())], "记下这次失败是应当的，界面不当成出错");
    let log = crewforge_studio::transcript::read(f.app.root(), &f.project.id, "001", 1000).unwrap();
    assert!(log.iter().any(|e| e.kind == "check_end" && e.data["what"] != "新写的单元测试" && e.data["red"].is_null()), "别的检查照常要求通过");
}

/// 执行记录里“新写的单元测试”每次的结果和预期。
fn new_test_checks(f: &Fixture) -> Vec<(bool, String)> {
    let log = crewforge_studio::transcript::read(f.app.root(), &f.project.id, "001", 1000).unwrap();
    log.iter().filter(|e| e.kind == "check_end" && e.data["what"] == "新写的单元测试").map(|e| (e.data["ok"] == true, e.data["red"].as_str().unwrap_or("").to_string())).collect()
}

#[tokio::test]
async fn a_test_that_does_not_fail_is_sent_back_then_blocked() {
    let mut f = fixture("M", true).await;
    f.fake("mkdir -p tests; cp \"$T/passing.py\" tests/test_a.py", IMPLEMENT, "完成");
    let error = format!("{:#}", f.run().await.unwrap_err());
    assert!(error.contains("测试现在就通过了"), "{error}");
    assert_eq!((f.runs("tester"), f.runs("developer")), (3, 0), "退回重写，开发没开始");
    assert_eq!(new_test_checks(&f), vec![(true, "must".to_string()); 3], "不该通过却通过了");
    let view = f.view();
    assert_eq!(view.tasks[0].state, "待开始", "测试写不好时任务还没开始");
    assert!(!f.main_has("tests/test_a.py"), "没有合并");

    // 缺用例编号同样退回
    let mut f = fixture("M", true).await;
    f.fake("mkdir -p tests; sed 's/C-退款-001/无编号/' \"$T/test.py\" > tests/test_a.py", IMPLEMENT, "完成");
    assert!(format!("{:#}", f.run().await.unwrap_err()).contains("找不到编号：C-退款-001"));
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
    f.merge().await.unwrap();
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
    // 人决定之前架构师先评估一次（只看不改），任务仍阻塞
    assert_eq!(f.runs("architect"), 1, "提出后架构师评估");
    assert!(f.view().assessment.is_some());
    f.fake(WRITE_TEST, IMPLEMENT, "结论：改测试。理由：用例要求是 1，测试写成了 2");
    assess::rerun(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    let assessment = f.view().assessment.unwrap();
    assert_eq!((assessment.verdict.as_str(), assessment.error.as_str()), ("改测试", ""));
    assert_eq!(f.view().tasks[0].state, "阻塞", "评估不改状态，等人选");

    // 人选了交给测试（界面把评估作为意见带上）
    f.fake(WRITE_TEST, "true", "完成");
    implement::unblock(&mut f.app, &f.project, "001", Role::Tester, "核对期望值", &Deny, &Quiet).await.unwrap();
    f.merge().await.unwrap();
    assert_eq!(f.view().summary.status, "完成", "{}", f.view().error);
    assert_eq!(f.runs("tester"), 2);
}

#[tokio::test]
async fn a_task_disputed_before_assessments_existed_can_be_assessed() {
    // 这个功能之前就因测试有误而阻塞的任务没有 test_disputed 记录：重做评估后照样显示、能按它选
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "测试有误：期望值应当是 2");
    assert!(f.run().await.is_err());
    let events = f.app.root().join("events.jsonl");
    let kept: String = std::fs::read_to_string(&events).unwrap().lines().filter(|l| !l.contains("\"test_disputed\"") && !l.contains("\"arch_assessed\"")).map(|l| format!("{l}\n")).collect();
    std::fs::write(&events, kept).unwrap();
    assert!(f.view().assessment.is_none());
    f.fake(WRITE_TEST, IMPLEMENT, "结论：改用例。新规则：期望值是 2");
    assess::rerun(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    assert_eq!(f.view().assessment.expect("重做的评估要显示").verdict, "改用例");
}

#[tokio::test]
async fn a_disputed_test_whose_assessment_says_change_the_design_can_reopen_the_design() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "测试有误：用例 C-退款-001 和设计说的时限对不上");
    assert!(f.run().await.is_err());
    f.fake(WRITE_TEST, IMPLEMENT, "结论：改设计。方案：设计里的时限改成和用例一致");
    assess::rerun(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    assert_eq!(f.view().assessment.unwrap().verdict, "改设计");
    flow::reopen_design(&mut f.app, &f.project, "001").await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "设计", "{}", view.error);
    assert!(view.tasks.is_empty(), "任务清单作废");
    let reopened = f.app.events().unwrap().events.into_iter().rev().find(|e| e.kind == "design_reopened").unwrap();
    assert!(reopened.data["reason"].as_str().unwrap().contains("时限改成和用例一致"), "退回原因是评估全文");
}

#[tokio::test]
async fn a_task_that_needs_an_architecture_change_is_blocked_and_resumes_with_the_new_design() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "需要改架构：这个任务要用 Redis，总体设计里没有");
    let error = f.run().await.unwrap_err().to_string();
    assert!(error.contains("需要改架构：这个任务要用 Redis"), "{error}");
    let blocked = f.view().tasks.iter().find(|t| t.state == "阻塞").map(|t| t.blocked.clone()).unwrap_or_default();
    assert!(blocked.starts_with("需要改架构：") && blocked.contains("Redis"), "{blocked}");
    assert!(!f.main_has("src/a.py"), "没有合并");
    let view = f.view();
    assert_eq!((view.arch_by.as_str(), view.arch_reason.as_str()), ("开发", "这个任务要用 Redis，总体设计里没有"));
    assert!(!view.arch_updated, "架构会话还没合并改动，不能点“架构已更新”");

    // 架构会话改好总体设计并合进主分支；点“架构已更新”：先把它并进需求分支，再让测试按最新的重新确认，然后实现
    write(&f.project.path, "src/cache.py", "# Redis 缓存\n");
    git(&f.project.path, &["add", "-A"]);
    git(&f.project.path, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--no-verify", "-m", "架构会话：加 Redis"]);
    f.app.append_event("arch_merged", Some(&f.project.id), serde_json::json!({"files": ["src/cache.py"]})).unwrap();
    assert!(f.view().arch_updated, "提出之后架构会话合并过改动");
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    implement::resume_task_after_arch(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, "001");
    assert!(worktree.join("src/cache.py").is_file(), "主分支上架构会话的改动并进了需求分支");
    assert_eq!(f.runs("tester"), 2, "测试按新架构核对过");
    f.merge().await.unwrap();
    assert_eq!(f.view().summary.status, "完成", "{}", f.view().error);
}

#[tokio::test]
async fn the_architect_assesses_an_architecture_change_and_choosing_another_approach_hands_it_to_the_developer() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "需要改架构：这个任务要用 Redis，总体设计里没有");
    assert!(f.run().await.unwrap_err().to_string().contains("阻塞"), "仍然停在阻塞");
    // 提出后自动评估一次；这里假 CLI 的回复第一行不是“结论：”，认不出建议，但全文照样记下
    assert_eq!(f.runs("architect"), 1, "提出后架构师评估");
    let assessment = f.view().assessment.expect("有评估");
    assert_eq!((assessment.verdict.as_str(), assessment.error.as_str()), ("", ""));

    // 重做评估：这次建议换做法
    f.fake(WRITE_TEST, IMPLEMENT, "结论：换做法。方案：用现有的进程内缓存代替 Redis");
    assess::rerun(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    let assessment = f.view().assessment.expect("有评估");
    assert_eq!(assessment.verdict, "换做法", "{:?}", assessment);
    assert!(assessment.text.contains("进程内缓存"));
    assert_eq!(f.view().tasks[0].state, "阻塞", "评估不改状态，等人选");

    // 选换做法：不再调用架构师，评估作为意见交给开发；任务回到进行中，停下等人继续
    implement::decline_task_arch(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    assert_eq!(f.runs("architect"), 2, "选的时候不再调用架构师");
    let task = f.view().tasks[0].clone();
    assert_eq!((task.state.as_str(), f.view().error.as_str()), ("进行中", ""));
    assert!(!f.main_has("src/a.py"));

    // 继续：开发拿着架构师的方案实现
    let developer = format!("printf '%s' \"$line\" > \"$T/dev_line\"; {IMPLEMENT}");
    f.fake(WRITE_TEST, &developer, "完成");
    f.run().await.unwrap();
    let line = std::fs::read_to_string(f.tmp.path().join("dev_line")).unwrap();
    assert!(line.contains("进程内缓存代替") && line.contains("不改架构"), "{line}");
    f.merge().await.unwrap();
    assert_eq!(f.view().summary.status, "完成", "{}", f.view().error);
}

#[tokio::test]
async fn a_failed_assessment_is_shown_and_can_be_retried() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "需要改架构：这个任务要用 Redis，总体设计里没有");
    assert!(f.run().await.is_err());
    // 架构师的会话没给出结果（这里让假 CLI 输出坏掉的 JSON）：记下原因，任务仍阻塞等人
    f.fake(WRITE_TEST, IMPLEMENT, "结论：换做法\\n坏掉");
    assess::rerun(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    let assessment = f.view().assessment.expect("有记录");
    assert!(!assessment.error.is_empty() && assessment.verdict.is_empty(), "{assessment:?}");
    assert_eq!(f.view().tasks[0].state, "阻塞");
    assert!(implement::decline_task_arch(&mut f.app, &f.project, "001", &Deny, &Quiet).await.is_err(), "评估没做成不能换做法");
    // 重做成功后错误消失
    f.fake(WRITE_TEST, IMPLEMENT, "结论：换做法。方案：用进程内缓存");
    assess::rerun(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    let assessment = f.view().assessment.unwrap();
    assert_eq!((assessment.verdict.as_str(), assessment.error.as_str()), ("换做法", ""));
}

#[tokio::test]
async fn choosing_another_approach_without_an_assessment_asks_to_assess_first() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "需要改架构：这个任务要用 Redis，总体设计里没有");
    assert!(f.run().await.is_err());
    // 评估没留下（比如这个功能之前就阻塞的任务）
    let events = f.app.root().join("events.jsonl");
    let kept: String = std::fs::read_to_string(&events).unwrap().lines().filter(|l| !l.contains("\"arch_assessed\"")).map(|l| format!("{l}\n")).collect();
    std::fs::write(&events, kept).unwrap();
    assert!(f.view().assessment.is_none());
    let error = implement::decline_task_arch(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap_err().to_string();
    assert!(error.contains("先重做评估"), "{error}");
    assert_eq!(f.view().tasks[0].state, "阻塞");
}

#[tokio::test]
async fn failing_implementation_is_retried_then_blocked() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, "mkdir -p src; printf 'def f():\\n    return 0\\n' > src/a.py", "完成");
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "测试");
    let error = f.run().await.unwrap_err().to_string();
    assert!(error.contains("开发改了 3 次仍不行"), "{error}");
    assert_eq!(f.runs("developer"), 1 + 3, "做任务一次，测试不过再改三次");
    assert!(!f.main_has("src/a.py"));
}

#[tokio::test]
async fn high_risk_waits_for_a_human_before_merging() {
    let mut f = fixture("高风险", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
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
    assert_eq!(f.runs("tester"), 1, "测试先写好，再搭框架");
    implement::accept(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    assert_eq!(f.view().summary.status, "测试", "{}", f.view().error);
    assert!(!f.main_has("tests/test_smoke.py"), "中途看过只是接着做，到最后一起合并");
    f.merge().await.unwrap();
    assert_eq!(f.view().summary.status, "完成", "{}", f.view().error);
    assert!(f.main_has("tests/test_smoke.py") && f.main_has("src/a.py"));
}


#[tokio::test]
async fn a_scaffold_requirement_is_built_by_the_architect_and_always_reviewed() {
    let mut f = fixture("架构", false).await;
    let wired = f.tmp.path().join("wired");
    for path in ["quality-gates.json", "knowledge-map.json", "scripts/check"] {
        write(&wired, path, &std::fs::read_to_string(f.project.path.join(path)).unwrap());
    }
    wire(&wired);
    // 架构师做这个任务时一次搭好：工程、冒烟测试和已接入的测试门禁
    write(f.tmp.path(), "scaffold.sh", "cp \"$T/wired/quality-gates.json\" \"$T/wired/knowledge-map.json\" .; cp \"$T/wired/scripts/check\" scripts/check; mkdir -p tests src; cp \"$T/wired/tests/test_smoke.py\" tests/; echo 'x = 1' > src/app.py\n");
    f.fake("exit 1", "exit 1", "完成");
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "待审", "{}", f.view().error);
    // 没经过测试和开发；批准之前主分支上什么都没有
    assert_eq!((f.runs("tester"), f.runs("developer")), (0, 0));
    assert!(f.runs("architect") >= 1);
    assert!(!f.main_has("tests/test_smoke.py") && !f.main_has("src/app.py"));
    assert!(f.view().tasks.iter().all(|t| t.state == "完成"), "{:?}", f.view().tasks);

    implement::accept(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    assert_eq!(f.view().summary.status, "完成", "{}", f.view().error);
    assert!(f.main_has("tests/test_smoke.py") && f.main_has("src/app.py"));
    assert_eq!((f.runs("tester"), f.runs("developer")), (0, 0), "之后也没有");
}

#[tokio::test]
async fn a_scaffold_requirement_without_a_working_gate_is_not_merged() {
    let mut f = fixture("架构", false).await;
    // 架构师什么都没接：做完时门禁还是待定，系统让架构师接上，仍然要人看
    write(f.tmp.path(), "scaffold.sh", "mkdir -p src; echo 'x = 1' > src/app.py\n");
    f.fake("exit 1", "exit 1", "完成");
    let result = f.run().await;
    assert!(result.is_err(), "门禁没接上不能往下走");
    assert!(!f.main_has("src/app.py"));
    assert_eq!((f.runs("tester"), f.runs("developer")), (0, 0));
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
    f.finish().await.unwrap();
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

/// 前置真的走完实施、合进主分支时，等它的需求自动回到设计。
#[tokio::test]
async fn finishing_a_prerequisite_releases_the_requirement_waiting_for_it() {
    let mut f = fixture("M", true).await;
    let dir = f.project.path.clone();
    flow::create_requirement(&f.project, "对账", "M", "每天对一次账").await.unwrap();
    let repo = Repo::open(&dir).unwrap();
    repo.set_requirement_depends("002", &["001".to_string()]).unwrap();
    repo.set_requirement_status("002", flow::WAITING).unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--no-verify", "-m", "002 等 001"]);
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    write(f.tmp.path(), "maps.sh", MAPS);
    f.finish().await.unwrap();
    assert_eq!(f.view().summary.status, "完成");
    let waiting = flow::view(&f.app, &f.project, "002").unwrap();
    assert_eq!((waiting.summary.status.as_str(), waiting.waiting_on.len()), ("设计", 0));
}

#[tokio::test]
async fn unreadable_maps_keep_the_requirement_open() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    write(f.tmp.path(), "maps.sh", "mkdir -p docs; echo '# 业务地图' > docs/业务地图.md\n");
    let error = f.finish().await.unwrap_err().to_string();
    assert!(error.contains("地图没更新好"), "{error}");
    assert_eq!(f.view().summary.status, "待审");
    assert!(!f.main_has("src/a.py"), "没合并");

    // 改对后再点继续就完成
    write(f.tmp.path(), "maps.sh", MAPS);
    implement::accept(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    assert_eq!(f.view().summary.status, "完成");
}

/// 开发顺手列了一堆“无需更新”，名称没登记过：不能写进历史，否则之后每次检查都失败。
#[tokio::test]
async fn waivers_with_unknown_names_do_not_block_the_task() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "文档无需更新（决策记录）：没有新增或推翻设计决定");
    f.finish().await.unwrap();
    assert_eq!(f.view().summary.status, "完成");
    assert!(f.view().waivers.is_empty(), "{:?}", f.view().waivers);

    // 登记过的名称照常记下给人看
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "文档无需更新（代码）：只是内部实现，行为没变");
    f.finish().await.unwrap();
    assert_eq!(f.view().waivers, ["文档无需更新（代码）：只是内部实现，行为没变"]);
}

#[tokio::test]
async fn a_task_blocked_for_architecture_before_the_record_existed_is_not_stuck() {
    // 早先阻塞的任务没有“提出要改架构”的记录，不知道什么时候提的：按已更新算，不把它卡住
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "需要改架构：这个任务要用 Redis");
    assert!(f.run().await.is_err());
    let events = f.app.root().join("events.jsonl");
    let kept: String = std::fs::read_to_string(&events).unwrap().lines().filter(|l| !l.contains("\"arch_needed\"")).map(|l| format!("{l}\n")).collect();
    std::fs::write(&events, kept).unwrap();
    assert!(f.view().arch_updated);
}

#[tokio::test]
async fn changing_the_requirement_after_the_tasks_are_split_goes_back_to_design_and_keeps_the_code() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    assert!(flow::change_requirement(&mut f.app, &f.project, "001", "  ").await.is_err(), "要写改什么");
    flow::change_requirement(&mut f.app, &f.project, "001", "退款时限改成 14 天").await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "设计", "{}", view.error);
    assert!(view.tasks.is_empty(), "任务清单作废");
    assert!(!view.requirement.content.contains("批准："));
    let event = f.app.events().unwrap().events.into_iter().rev().find(|e| e.kind == "design_reopened").unwrap();
    assert_eq!((event.data["by"].as_str(), event.data["reason"].as_str()), (Some("人"), Some("退款时限改成 14 天")));
    assert!(flow::change_requirement(&mut f.app, &f.project, "001", "再改").await.is_err(), "任务还没拆：直接在对话里说");
}

#[tokio::test]
async fn a_task_that_needs_a_design_change_reopens_the_design_and_goes_through_approval_again() {
    let mut f = fixture("M", true).await;
    // 开发写了实现但说要改架构；架构师评估说改设计，人选了改设计
    // 实现时顺带更新了现行设计：退回后不能算成架构师在设计阶段改的
    let implement = format!("{IMPLEMENT}; mkdir -p docs/技术设计; echo '# 缓存' > docs/技术设计/缓存.md");
    f.fake(WRITE_TEST, &implement, "需要改架构：这个任务要用 Redis，总体设计里没有");
    assert!(f.run().await.is_err());
    // 架构师评估：改设计
    f.fake(WRITE_TEST, IMPLEMENT, "结论：改设计。方案：不用 Redis 就得改用例的时限");
    assess::rerun(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    assert_eq!(f.view().assessment.unwrap().verdict, "改设计");
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, "001");
    let requirement = || std::fs::read_dir(worktree.join("docs/需求")).unwrap().next().unwrap().unwrap().path();

    // 退回设计：状态回到设计，批准去掉，任务清单作废，已有实现保留
    flow::reopen_design(&mut f.app, &f.project, "001").await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "设计");
    assert!(view.tasks.is_empty(), "任务清单作废");
    assert!(!worktree.join("docs/任务/001-退款.md").exists());
    assert!(!std::fs::read_to_string(requirement()).unwrap().contains("批准："));
    assert!(worktree.join("src/a.py").is_file() && worktree.join("docs/技术设计/缓存.md").is_file(), "已有实现保留");
    assert!(flow::reopen_design(&mut f.app, &f.project, "001").await.is_err(), "不在实施中不能再退回");

    // 重走：架构师改设计 → 测试改用例（已有实现，测试通过也合格）→ 批准并重新拆任务 → 三方核对
    let t = f.tmp.path().display();
    let script = format!(
        "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" >> '{t}/lines'\necho '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"x\"}}'\n\
         case \"$*\" in\n\
         *你是架构师*) case \"$line\" in *拆成任务*) printf '# 001 退款 任务\\n\\n- [ ] 001-1 调整时限（C-退款-001）\\n\\n## 进度\\n' > docs/任务/001-退款.md ;; *) mkdir -p docs/设计; echo '# 退款：改成进程内缓存' > docs/设计/001-退款.md ;; esac ;;\n\
         *你是测试*) case \"$line\" in *一起核对*) ;; *) echo '时限改为会话内。' >> docs/用例/退款.md ;; esac ;;\n\
         esac\n\
         echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"完成\",\"usage\":{{}}}}'\n"
    );
    let path = f.tmp.path().join("fake");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    // 核对的回复第一行不是“核对通过”，都当有问题停下；人点继续进入任务就绪
    for expected in ["用例", "拆任务", "核对", "核对有问题", "待实施"] {
        flow::advance(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
        assert_eq!(f.view().summary.status, expected, "{}", f.view().error);
    }
    let lines = std::fs::read_to_string(f.tmp.path().join("lines")).unwrap();
    assert!(lines.contains("退回了设计") && lines.contains("改用例的时限"), "架构师知道为什么退回");
    assert!(lines.contains("测试现在就通过也可以"), "写测试时知道已有实现");
    assert_eq!(new_test_checks(&f).last().unwrap().1, "may", "已有实现时通过、失败都正常");
    assert!(lines.contains("只列还要做或要改的任务"), "拆任务时知道已有实现");
    assert!(std::fs::read_to_string(requirement()).unwrap().contains("批准："), "重新批准");
    assert_eq!(f.view().tasks[0].title, "调整时限");
}

/// 在主分支上提交（模拟别的需求先合进去）。
fn commit_main(f: &Fixture, files: &[(&str, &str)]) {
    for (path, content) in files {
        write(&f.project.path, path, content);
    }
    git(&f.project.path, &["add", "-A"]);
    git(&f.project.path, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--no-verify", "-m", "别的需求先合进来"]);
}

fn worktree(f: &Fixture) -> std::path::PathBuf {
    crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, "001")
}

/// 主分支上的实现和测试都和这个需求冲突（两边各自新建了同名文件）。
const MAIN_IMPL: &str = "def f():\n    return 1  # 主分支的实现\n";
const MAIN_TEST: &str = "\"\"\"C-退款-001\"\"\"\nimport unittest\n\n\nclass T(unittest.TestCase):\n    def test_main(self):\n        pass\n";
/// 开发解决冲突：取主分支的实现，测试两边合在一起（用这个需求的）。
const RESOLVE: &str = "case \"$line\" in *有冲突*) printf 'def f():\\n    return 1  # 主分支的实现\\n' > src/a.py; cp \"$T/test.py\" tests/test_a.py ;; *) mkdir -p src; printf 'def f():\\n    return 1\\n' > src/a.py ;; esac";

#[tokio::test]
async fn a_merge_conflict_is_resolved_by_the_developer_then_tested_and_reviewed_again() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "待审");
    commit_main(&f, &[("src/a.py", MAIN_IMPL), ("tests/test_a.py", MAIN_TEST)]);

    // 点合并：冲突交给开发解决，解决后回到“测试”，列出解决冲突时改了的测试
    let developer = format!("printf '%s' \"$line\" > \"$T/dev_line\"; {RESOLVE}");
    f.fake(WRITE_TEST, &developer, "完成");
    implement::accept(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    let view = f.view();
    assert_eq!((view.summary.status.as_str(), view.error.as_str()), ("测试", ""));
    let resolved = view.merge_resolved.expect("列出解决了的冲突");
    assert_eq!(resolved.files, ["src/a.py", "tests/test_a.py"]);
    assert_eq!(resolved.reviewed, ["tests/test_a.py"], "测试、用例和文档要人看");
    let line = std::fs::read_to_string(f.tmp.path().join("dev_line")).unwrap();
    assert!(line.contains("主分支为准") || line.contains("已经合进主分支的为准"), "{line}");
    assert!(line.contains("src/a.py") && line.contains("tests/test_a.py"), "告诉开发哪些文件冲突");
    let main = git(&f.project.path, &["rev-parse", "HEAD"]);
    git(&worktree(&f), &["merge-base", "--is-ancestor", &main, "HEAD"]);
    assert!(!git(&worktree(&f), &["rev-list", "--merges", "-n", "1", "HEAD"]).is_empty(), "提交成了合并");

    // 继续：跑全部测试（解决冲突时改的测试是新的基准，不算“写完后被改过”），再次待审，合并
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "待审", "{}", f.view().error);
    assert!(f.view().merge_resolved.is_some(), "待审时还要给人看");
    implement::accept(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    assert_eq!(f.view().summary.status, "完成", "{}", f.view().error);
    assert!(std::fs::read_to_string(f.project.path.join("src/a.py")).unwrap().contains("主分支的实现"));
}

#[tokio::test]
async fn a_merge_conflict_the_developer_cannot_resolve_is_undone_and_left_to_a_human() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    f.run().await.unwrap();
    commit_main(&f, &[("src/a.py", MAIN_IMPL)]);
    let before = git(&worktree(&f), &["rev-parse", "HEAD"]);

    f.fake(WRITE_TEST, "true", "合并冲突要人定：主分支和这个需求对退款金额的规则不一样");
    let error = implement::accept(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap_err().to_string();
    assert!(error.contains("退款金额的规则不一样") && error.contains("合并已撤销") && error.contains("src/a.py"), "{error}");
    assert_eq!(f.view().summary.status, "待审");
    assert_eq!(git(&worktree(&f), &["rev-parse", "HEAD"]), before, "需求分支回到合并前");
    assert_eq!(git(&worktree(&f), &["status", "--porcelain"]), "", "工作区干净");
}

#[tokio::test]
async fn resolving_a_conflict_must_not_touch_tests_without_conflicts() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    f.run().await.unwrap();
    commit_main(&f, &[("src/a.py", MAIN_IMPL)]);
    let before = git(&worktree(&f), &["rev-parse", "HEAD"]);

    let developer = format!("{RESOLVE}; echo '# 顺手改了' >> tests/test_smoke.py");
    f.fake(WRITE_TEST, &developer, "完成");
    let error = implement::accept(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap_err().to_string();
    assert!(error.contains("不能改的文件") && error.contains("tests/test_smoke.py"), "{error}");
    assert_eq!(git(&worktree(&f), &["rev-parse", "HEAD"]), before);
    assert_eq!(git(&worktree(&f), &["status", "--porcelain"]), "");
}

#[tokio::test]
async fn new_commits_on_main_that_break_the_tests_send_the_requirement_back_to_testing() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    f.run().await.unwrap();
    // 没有冲突，但合在一起测试不过
    commit_main(&f, &[("tests/test_main.py", "import unittest\n\n\nclass M(unittest.TestCase):\n    def test_broken(self):\n        self.fail('主分支和这个需求合在一起坏了')\n")]);
    let error = implement::accept(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap_err().to_string();
    assert!(error.contains("测试没通过") && error.contains("回到“测试”"), "{error}");
    assert_eq!(f.view().summary.status, "测试");
    assert!(!f.main_has("src/a.py"), "没有合进主分支");
}

/// 并进主分支后检查被停下：再点继续要补上检查，没过就交给开发，不能当成地图的问题。
#[tokio::test]
async fn an_interrupted_check_after_merging_main_is_done_again() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    f.run().await.unwrap();
    commit_main(&f, &[("tests/test_main.py", "import time, unittest\n\n\nclass M(unittest.TestCase):\n    def test_broken(self):\n        time.sleep(3)\n        self.fail('合在一起坏了')\n")]);
    let id = f.project.id.clone();
    let stop = async {
        for _ in 0..400 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            if git(&worktree(&f), &["ls-files", "tests/test_main.py"]).is_empty() {
                continue;
            }
            if crewforge_studio::session::stop(&id, "001") {
                return;
            }
        }
    };
    let mut app = AppData::open(f.app.root().to_path_buf()).unwrap();
    let (stopped, ()) = tokio::join!(implement::accept(&mut app, &f.project, "001", &Deny, &Quiet), stop);
    assert!(format!("{:#}", stopped.unwrap_err()).contains("停止"));
    assert_eq!(f.view().summary.status, "待审");
    let error = implement::accept(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap_err().to_string();
    assert!(error.contains("回到“测试”"), "{error}");
    assert_eq!(f.view().summary.status, "测试");
}

#[tokio::test]
async fn files_git_merged_by_itself_are_not_counted_as_the_developers_changes() {
    // 一个测试文件两边都改过（不同的地方），git 自动合并好了，内容和哪一边都不一样：不算开发改的
    let mut f = fixture("M", true).await;
    let tester = format!("{WRITE_TEST}; printf '\\n# 需求分支加的\\n' >> tests/test_smoke.py");
    f.fake(&tester, IMPLEMENT, "完成");
    f.run().await.unwrap();
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "待审", "{}", f.view().error);
    commit_main(&f, &[("src/a.py", MAIN_IMPL), ("tests/test_smoke.py", &format!("# 主分支加的\n{SMOKE}"))]);
    f.fake(WRITE_TEST, RESOLVE, "完成");
    implement::accept(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    let view = f.view();
    assert_eq!((view.summary.status.as_str(), view.error.as_str()), ("测试", ""));
    assert_eq!(view.merge_resolved.unwrap().files, ["src/a.py"], "自动合并的测试不算冲突");
    let smoke = std::fs::read_to_string(worktree(&f).join("tests/test_smoke.py")).unwrap();
    assert!(smoke.contains("主分支加的") && smoke.contains("需求分支加的"), "两边的改动都在");
}

#[tokio::test]
async fn starting_implementation_merges_main_first() {
    let mut f = fixture("M", true).await;
    commit_main(&f, &[("docs/别的需求.md", "# 别的需求先合进来了\n")]);
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    assert!(worktree(&f).join("docs/别的需求.md").is_file(), "开始实施前并了主分支");
}

#[tokio::test]
async fn a_long_block_reason_is_shown_in_full_while_the_task_file_keeps_a_short_line() {
    let mut f = fixture("M", true).await;
    let long = "原因很长".repeat(120);
    f.fake(WRITE_TEST, IMPLEMENT, &format!("测试有误：{long}结尾"));
    assert!(f.run().await.is_err());
    let task = f.view().tasks[0].clone();
    assert_eq!(task.state, "阻塞");
    assert!(task.blocked.ends_with("结尾") && task.blocked.contains(&long), "界面拿到完整原因");
    let file = std::fs::read_to_string(worktree(&f).join("docs/任务/001-退款.md")).unwrap();
    let line = file.lines().find(|l| l.contains("001-1")).unwrap();
    assert!(!line.contains("结尾") && line.chars().count() < 400, "任务文件里只留前 300 字：{line}");
}

/// 测试名里带用例编号的单元测试（失败时能从输出里认出是哪条用例）。
const NAMED_TEST: &str = "\
import os, sys, unittest
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


class T(unittest.TestCase):
    def test_C_退款_001(self):
        from src.a import f
        self.assertEqual(f(), 1)
";

/// 把需求分支上的实现改坏并提交（代替“做完任务后单元测试失败”）。
fn break_implementation(f: &Fixture) {
    let dir = worktree(f);
    write(&dir, "src/a.py", "def f():\n    return 2\n");
    git(&dir, &["add", "-A"]);
    git(&dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--no-verify", "-m", "改坏"]);
}

#[tokio::test]
async fn an_integration_case_needs_no_test_code() {
    // 集成用例由 AI 对照用例测：写测试时不要求测试代码里有它的编号，也不接 e2e 门禁
    let mut f = fixture("M", true).await;
    let case = "# 退款\n\n## C-退款-001 可退款\n类型：单元　验证：自动　需求：001\n\n应当允许。\n\n## C-退款-002 页面上退款\n类型：集成　验证：自动　需求：001\n\n点退款按钮后看到已退款。\n";
    commit_main(&f, &[("docs/用例/退款.md", case)]);
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "测试", "{}", view.error);
    assert!(!std::fs::read_to_string(worktree(&f).join("quality-gates.json")).unwrap().contains(r#""e2e": { "status": "已接入""#), "不替项目接 e2e 门禁");
    let item = |id: &str| view.case_items.iter().find(|c| c.id == id).unwrap().result.clone();
    assert_eq!(item("C-退款-002"), "", "集成用例在需求里没有程序跑的结果");
}

#[tokio::test]
async fn the_developer_can_dispute_a_failing_unit_test_in_the_test_step() {
    let mut f = fixture("M", true).await;
    write(f.tmp.path(), "test.py", NAMED_TEST);
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "测试", "{}", f.view().error);
    break_implementation(&f);
    // 测试步骤里开发说测试写错了：挂到覆盖这条用例的任务上，回到实施中，架构师评估
    f.fake(WRITE_TEST, "true", "测试有误：C-退款-001 的期望值写错了");
    let error = format!("{:#}", f.run().await.unwrap_err());
    assert!(error.contains("阻塞"), "{error}");
    let view = f.view();
    assert_eq!(view.summary.status, "实施中");
    assert_eq!((view.tasks[0].state.as_str(), view.tasks[0].blocked.starts_with("开发认为测试有误：")), ("阻塞", true), "{:?}", view.tasks[0]);
    assert!(view.assessment.is_some(), "架构师评估过");
}

/// 停在“测试”时人说的话：先交给开发，接着它在这一步的会话，做完再跑测试；没启动成的话还在，听到以后不再重复。
#[tokio::test]
async fn words_said_in_the_test_step_reach_the_developer_before_the_tests_run_again() {
    use crewforge_store::settings::{self, Settings};
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    break_implementation(&f);
    // 开发在这一步停在半路
    f.fake(WRITE_TEST, "touch \"$T/started\"; sleep 60", "完成");
    let (started, project) = (f.tmp.path().join("started"), f.project.id.clone());
    let stopper = async {
        while !started.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(crewforge_studio::session::stop(&project, "001"));
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(50), async { tokio::join!(f.run(), stopper) }).await.expect("停止后马上返回");
    assert!(format!("{:#}", result.unwrap_err()).contains("已由你停止"));
    assert_eq!(f.view().summary.status, "测试");

    let root = f.app.root().to_path_buf();
    settings::save(&root, &Settings { paused: true, ..Default::default() }).unwrap();
    implement::say(&mut f.app, &f.project, "001", "刚才误点了跳过，重新问我", &Deny, &Quiet).await.unwrap_err();
    settings::save(&root, &Settings::default()).unwrap();
    // 第一次只回答、没修好；接着测试没过，照常退给开发
    f.fake(WRITE_TEST, &format!("if [ -f \"$T/heard\" ]; then {IMPLEMENT}; fi; touch \"$T/heard\""), "完成");
    let before = f.runs("developer");
    f.run().await.unwrap();
    let runs: Vec<serde_json::Value> = f.app.events().unwrap().events.into_iter().filter(|e| e.kind == "run_started" && e.data["role"] == "developer").map(|e| e.data).skip(before).collect();
    let told: Vec<bool> = runs.iter().map(|r| r["instruction"].as_str().unwrap().contains("重新问我")).collect();
    assert_eq!(told, [true, false], "先听到话，之后只说测试哪里没过");
    assert_eq!((runs[0]["target"].as_str(), runs[0]["resumed"].as_bool()), (Some("001"), Some(true)), "接着这一步的会话");
    assert_eq!(f.view().summary.status, "待审", "{}", f.view().error);
}

/// 说“测试有误”的同时又动了测试文件：测试还原，争议照样走得下去。
#[tokio::test]
async fn disputing_while_also_editing_the_test_restores_it_and_still_reaches_the_assessment() {
    let mut f = fixture("M", true).await;
    write(f.tmp.path(), "test.py", NAMED_TEST);
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    break_implementation(&f);
    f.fake(WRITE_TEST, "echo '# 改了' >> tests/test_a.py; echo '# 正常的修改' >> src/a.py", "测试有误：C-退款-001 的期望值写错了");
    let error = format!("{:#}", f.run().await.unwrap_err());
    assert!(error.contains("阻塞"), "{error}");
    let view = f.view();
    assert_eq!((view.summary.status.as_str(), view.tasks[0].state.as_str()), ("实施中", "阻塞"));
    let read = |p: &str| std::fs::read_to_string(worktree(&f).join(p)).unwrap();
    assert!(!read("tests/test_a.py").contains("改了") && read("src/a.py").contains("正常的修改"));
    assert_eq!(git(&worktree(&f), &["status", "--porcelain"]), "");
}

/// 人写了意见，但执行没启动成（暂停）：再继续时意见还在。
#[tokio::test]
async fn a_comment_survives_a_run_that_could_not_start() {
    use crewforge_store::settings::{self, Settings};
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "测试有误：不对");
    f.run().await.unwrap_err();
    let root = f.app.root().to_path_buf();
    settings::save(&root, &Settings { paused: true, ..Default::default() }).unwrap();
    implement::unblock(&mut f.app, &f.project, "001", Role::Tester, "按七天算", &Deny, &Quiet).await.unwrap_err();
    settings::save(&root, &Settings::default()).unwrap();
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    let told: Vec<String> = f.app.events().unwrap().events.into_iter().filter(|e| e.kind == "run_started").map(|e| e.data["instruction"].as_str().unwrap_or_default().to_string()).filter(|i| i.contains("按七天算")).collect();
    assert_eq!(told.len(), 2, "测试和开发都看得到：{told:?}");
}

/// 做任务时停下（比如误点了跳过提问再停止）：人说的话交给开发，接着原来的会话做，不用改需求；之前的意见还在。
#[tokio::test]
async fn words_said_while_a_task_is_stopped_reach_the_developer_in_the_same_session() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    let early = implement::say(&mut f.app, &f.project, "001", "早了", &Deny, &Quiet).await.unwrap_err();
    assert!(format!("{early:#}").contains("只有实施中"), "{early:#}");

    // 开发停在半路
    f.fake(WRITE_TEST, "touch \"$T/started\"; sleep 60", "完成");
    let (started, project) = (f.tmp.path().join("started"), f.project.id.clone());
    let stopper = async {
        while !started.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(crewforge_studio::session::stop(&project, "001"));
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(50), async { tokio::join!(f.run(), stopper) }).await.expect("停止后马上返回");
    assert!(format!("{:#}", result.unwrap_err()).contains("已由你停止"));
    assert_eq!((f.view().summary.status.as_str(), f.view().tasks[0].state.as_str()), ("实施中", "进行中"));

    // 第一次说完又没启动成，第二次说的接在后面
    use crewforge_store::settings::{self, Settings};
    let root = f.app.root().to_path_buf();
    settings::save(&root, &Settings { paused: true, ..Default::default() }).unwrap();
    implement::say(&mut f.app, &f.project, "001", "金额按分算", &Deny, &Quiet).await.unwrap_err();
    settings::save(&root, &Settings::default()).unwrap();
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    implement::say(&mut f.app, &f.project, "001", "刚才误点了跳过，重新问我", &Deny, &Quiet).await.unwrap();
    let last = f.app.events().unwrap().events.into_iter().rev().find(|e| e.kind == "run_started").unwrap().data;
    let told = last["instruction"].as_str().unwrap();
    assert_eq!((last["role"].as_str(), last["resumed"].as_bool()), (Some("developer"), Some(true)), "接着原来的会话");
    assert!(told.contains("重新问我") && told.contains("金额按分算"), "{told}");
    assert_eq!(f.view().summary.status, "测试", "做完接着往下走");
}

/// 测试一步开发说测试有误，但失败的用例不属于这个需求的任务（或认不出是哪条）：不再只显示原因让人自己想，
/// 挂在最后一个任务上，照样让架构师评估，界面给卡片。
#[tokio::test]
async fn a_dispute_about_another_requirements_test_is_assessed_on_the_last_task() {
    let mut f = fixture("M", true).await;
    // 主分支上别的需求的单元用例 C-订单-001，它的测试是坏的
    let order_test = "import unittest\n\n\nclass O(unittest.TestCase):\n    def test_C_订单_001(self):\n        self.fail('坏的')\n";
    commit_main(&f, &[("docs/用例/订单.md", "# 订单\n\n## C-订单-001 下单\n类型：单元　验证：自动　需求：009\n\n能下单。\n"), ("tests/test_order.py", order_test)]);
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "测试", "{}", f.view().error);
    let architect = f.runs("architect");
    f.fake(WRITE_TEST, IMPLEMENT, "测试有误：C-订单-001 的测试和用例对不上");
    let error = format!("{:#}", f.run().await.unwrap_err());
    assert!(error.contains("任务 001-1 阻塞") && error.contains("不属于这个需求的任务") && error.contains("C-订单-001"), "{error}");
    let view = f.view();
    assert_eq!(view.summary.status, "实施中", "回到实施中，阻塞卡片在那里");
    let task = view.tasks.iter().find(|t| t.id == "001-1").unwrap();
    assert!(task.blocked.starts_with(assess::TEST_DISPUTE_PREFIX) && task.blocked.contains("挂在最后一个任务上"), "{:?}", task.blocked);
    assert_eq!(f.runs("architect"), architect + 1, "架构师评估了一次");
    assert!(view.assessment.is_some(), "界面拿得到评估，给卡片");
}

/// 任务因为其他原因阻塞（这里是开发改了测试）：停下之前也让架构师评估怎么解开，界面给卡片。
#[tokio::test]
async fn a_task_blocked_for_another_reason_is_assessed_too() {
    let mut f = fixture("M", true).await;
    // 开发每次都改测试文件：改了三次仍改动了不能改的文件，任务阻塞
    f.fake(WRITE_TEST, &format!("{IMPLEMENT}; echo '# 改' >> tests/test_a.py"), "完成");
    let architect = f.runs("architect");
    assert!(f.run().await.is_err());
    let view = f.view();
    let task = view.tasks.iter().find(|t| t.id == "001-1").unwrap();
    assert!(task.blocked.contains("不能改的文件"), "{:?}", task.blocked);
    assert_eq!(f.runs("architect"), architect + 1, "架构师评估了一次");
    assert!(view.assessment.is_some(), "界面拿得到评估，给卡片");
    let asked = f.app.events().unwrap().events.into_iter().rev().find(|e| e.kind == "run_started" && e.data["role"] == "architect").unwrap();
    assert!(asked.data["instruction"].as_str().unwrap_or("").contains("阻塞了，原因"), "给架构师的是阻塞的评估");
    assert!(!view.retest && !asked.data["instruction"].as_str().unwrap_or("").contains("重跑测试"), "任务没做完过，不能只重跑");
    assert!(implement::retest(&mut f.app, &f.project, "001", &Deny, &Quiet).await.is_err());
    assert_eq!(f.view().tasks[0].state, "阻塞", "拒绝时什么都不动");
}

#[tokio::test]
async fn bugs_handed_over_from_a_chat_wait_for_verification_once_the_requirement_is_merged() {
    let mut f = fixture("M", true).await;
    // 修 B001 的对话 v1 转成了这个需求 001（对话模式里留下的记录）
    commit_main(&f, &[("docs/bug/B001-退款没反应.md", "# B001 退款没反应\n用例：C-退款-001\n状态：修复中\n\n## 现象\n\n没反应\n")]);
    f.app.append_event("bug_fixing", Some(&f.project.id), serde_json::json!({"bug": "B001", "chat": "v1"})).unwrap();
    f.app.append_event("vibe_closed", Some(&f.project.id), serde_json::json!({"chat": "v1", "requirement": "001"})).unwrap();
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.finish().await.unwrap();
    let text = std::fs::read_to_string(f.project.path.join("docs/bug/B001-退款没反应.md")).unwrap();
    assert!(text.contains("状态：待验证") && text.contains("需求 001 已合并"), "{text}");
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]), "");
}

#[tokio::test]
async fn bugs_of_a_requirement_that_was_divided_wait_until_every_part_is_done() {
    let mut f = fixture("M", true).await;
    // 修 B001 的对话转成了需求 090，090 拆成 001 和 002（002 已完成）；B002 的 091 拆成 001 和 003（003 还在设计）
    commit_main(&f, &[
        ("docs/bug/B001-退款没反应.md", "# B001 退款没反应\n用例：C-退款-001\n状态：修复中\n\n## 现象\n\n没反应\n"),
        ("docs/bug/B002-金额不对.md", "# B002 金额不对\n用例：C-退款-001\n状态：修复中\n\n## 现象\n\n少一分\n"),
        ("docs/需求/002-退款记录.md", "# 002 退款记录\n级别：M\n状态：完成\n\n## 目标\n\n记下退款。\n"),
        ("docs/需求/003-退款通知.md", "# 003 退款通知\n级别：M\n状态：设计\n\n## 目标\n\n通知。\n"),
    ]);
    let event = |f: &mut Fixture, kind: &str, data: serde_json::Value| f.app.append_event(kind, Some(&f.project.id.clone()), data).unwrap();
    event(&mut f, "bug_fixing", serde_json::json!({"bug": "B001", "chat": "v1"}));
    event(&mut f, "vibe_closed", serde_json::json!({"chat": "v1", "requirement": "090"}));
    event(&mut f, "requirement_divided", serde_json::json!({"requirement": "090", "into": ["001", "002"]}));
    event(&mut f, "bug_fixing", serde_json::json!({"bug": "B002", "chat": "v2"}));
    event(&mut f, "vibe_closed", serde_json::json!({"chat": "v2", "requirement": "091"}));
    event(&mut f, "requirement_divided", serde_json::json!({"requirement": "091", "into": ["001", "003"]}));
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.finish().await.unwrap();
    let status = |name: &str| std::fs::read_to_string(f.project.path.join("docs/bug").join(name)).unwrap();
    assert!(status("B001-退款没反应.md").contains("状态：待验证") && status("B001-退款没反应.md").contains("需求 090 拆出的需求都已完成"));
    assert!(status("B002-金额不对.md").contains("状态：修复中"), "003 还没做完");
}

/// 测试这一步被别的需求文档挡住（它引用了主分支上还没有的用例，合主分支时带进来的）：不交给开发空转，停下；
/// 主分支上改掉之后，再点继续会先把主分支并进来，检查就过了。
#[tokio::test]
async fn a_test_step_blocked_by_another_requirements_document_does_not_go_to_the_developer() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "测试", "{}", f.view().error);

    // 主分支上有个旧版建的需求，目标里引用了还没有的用例；之前合主分支时带进了需求分支
    let dir = f.project.path.clone();
    let path = Repo::open(&dir).unwrap().create_requirement(&NewRequirement { name: "核对".into(), level: "M".into(), goal: "补 C-退款-029 的测试".into(), ..Default::default() }).unwrap().path;
    git(&dir, &["add", "-A"]);
    git(&dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--no-verify", "-m", "旧版建的需求"]);
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&dir, "001");
    git(&worktree, &["-c", "user.name=t", "-c", "user.email=t@t", "merge", "-q", "--no-edit", "main"]);

    let developer = f.runs("developer");
    let err = f.run().await.unwrap_err().to_string();
    assert!(err.contains("docs/需求/002-核对.md") && err.contains("C-退款-029"), "{err}");
    assert_eq!(f.runs("developer"), developer, "开发改不了，不交给开发");
    assert_eq!(f.view().blocked_by.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["002"]);

    // 系统在主分支上改掉编号；再继续时先并主分支，检查通过
    assert_eq!(flow::fix_case_refs(&mut f.app, &f.project, "001", &["002".to_string()]).await.unwrap(), ["002"]);
    assert!(!std::fs::read_to_string(&path).unwrap().contains("C-退款-029"));
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "待审", "{}", f.view().error);
    assert_eq!(f.runs("developer"), developer);
    assert_eq!(f.view().error, "", "这一步走成了，之前停下的原因不再显示（测试一步不启动角色，光看“又开始执行”清不掉）");
    assert!(f.view().blocked_by.is_empty());
}

/// 需求结束后统一收尾：由需求接着修的 bug，需求撤掉了退回未修复；拆出的需求有完成、有撤掉的，改为待验证。
#[tokio::test]
async fn bugs_go_back_to_open_when_the_requirement_fixing_them_is_withdrawn() {
    let mut f = fixture("M", true).await;
    // B001 由需求 002 修；B002 由需求 090 修，090 拆成 001 和 003
    commit_main(&f, &[
        ("docs/bug/B001-退款没反应.md", "# B001 退款没反应\n用例：C-退款-001\n状态：修复中\n\n## 现象\n\n没反应\n"),
        ("docs/bug/B002-金额不对.md", "# B002 金额不对\n用例：C-退款-001\n状态：修复中\n\n## 现象\n\n少一分\n"),
        ("docs/需求/002-退款按钮.md", "# 002 退款按钮\n级别：M\n状态：设计\n\n## 目标\n\n按钮。\n"),
        ("docs/需求/003-退款通知.md", "# 003 退款通知\n级别：M\n状态：设计\n\n## 目标\n\n通知。\n"),
        ("docs/需求/090-退款.md", "# 090 退款\n级别：M\n状态：已拆分\n\n## 目标\n\n退款。\n"),
    ]);
    let event = |f: &mut Fixture, kind: &str, data: serde_json::Value| f.app.append_event(kind, Some(&f.project.id.clone()), data).unwrap();
    event(&mut f, "bug_fixing", serde_json::json!({"bug": "B001", "chat": "v1"}));
    event(&mut f, "vibe_closed", serde_json::json!({"chat": "v1", "requirement": "002"}));
    event(&mut f, "bug_fixing", serde_json::json!({"bug": "B002", "chat": "v2"}));
    event(&mut f, "vibe_closed", serde_json::json!({"chat": "v2", "requirement": "090"}));
    event(&mut f, "requirement_divided", serde_json::json!({"requirement": "090", "into": ["001", "003"]}));
    let status = |f: &Fixture, name: &str| std::fs::read_to_string(f.project.path.join("docs/bug").join(name)).unwrap();

    flow::withdraw(&mut f.app, &f.project, "002", "不要了").await.unwrap();
    assert!(status(&f, "B001-退款没反应.md").contains("状态：未修复") && status(&f, "B001-退款没反应.md").contains("需求 002 撤掉了"), "{}", status(&f, "B001-退款没反应.md"));
    flow::withdraw(&mut f.app, &f.project, "003", "不要了").await.unwrap();
    assert!(status(&f, "B002-金额不对.md").contains("状态：修复中"), "001 还没做完");

    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.finish().await.unwrap();
    assert!(status(&f, "B002-金额不对.md").contains("状态：待验证") && status(&f, "B002-金额不对.md").contains("需求 090 拆出的需求都已结束"), "{}", status(&f, "B002-金额不对.md"));
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]), "");
}

/// 合进主分支没成功（主目录有没提交的改动）：不记“完成”，仍停在待审，显示原因；处理后点继续再合，地图不再让架构师重做。
#[tokio::test]
async fn a_failed_final_merge_stays_in_review_and_can_be_retried() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "待审", "{}", f.view().error);
    let readme = f.project.path.join("AGENTS.md");
    let before = std::fs::read_to_string(&readme).unwrap();
    std::fs::write(&readme, format!("{before}\n人正在改\n")).unwrap();
    let err = format!("{:#}", implement::accept(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap_err());
    assert!(err.contains("还停在待审") && err.contains("未提交的改动"), "{err}");
    let view = f.view();
    assert_eq!(view.summary.status, "待审", "没合进去就不是完成");
    assert!(view.error.contains("还停在待审"), "界面看得到原因：{}", view.error);
    let architect = f.runs("architect");

    std::fs::write(&readme, before).unwrap();
    implement::accept(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    assert_eq!(f.view().summary.status, "完成");
    assert_eq!(Repo::open(&f.project.path).unwrap().requirement("001").unwrap().status, "完成", "主分支上也是完成");
    assert_eq!(f.runs("architect"), architect, "地图上次更新好了，不再重做");
}

/// 任务因为其他原因阻塞（开发改了测试），架构师评估说要改设计：卡片里的“退回设计”能用，带给架构师的是评估。
#[tokio::test]
async fn a_task_blocked_for_another_reason_can_reopen_the_design() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, &format!("{IMPLEMENT}; echo '# 改' >> tests/test_a.py"), "完成");
    assert!(f.run().await.is_err());
    let task = f.view().tasks.into_iter().find(|t| t.id == "001-1").unwrap();
    assert!(task.blocked.contains("不能改的文件"), "{:?}", task.blocked);
    f.fake(WRITE_TEST, IMPLEMENT, "结论：改设计。方案：设计里把测试夹具的位置写清楚");
    assess::rerun(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    assert_eq!(f.view().assessment.unwrap().verdict, "改设计");
    flow::reopen_design(&mut f.app, &f.project, "001").await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "设计", "{}", view.error);
    assert!(view.tasks.is_empty(), "任务清单作废");
    let reopened = f.app.events().unwrap().events.into_iter().rev().find(|e| e.kind == "design_reopened").unwrap();
    assert_eq!(reopened.data["task"], "001-1");
    assert!(reopened.data["reason"].as_str().unwrap().contains("测试夹具的位置"), "退回原因是评估全文");
}

/// 没有阻塞的任务时不能退回设计。
#[tokio::test]
async fn the_design_is_not_reopened_without_a_blocked_task() {
    let mut f = fixture("M", true).await;
    // 实施中、任务都没阻塞
    Repo::open(&f.project.path).unwrap().set_requirement_status("001", flow::BUILDING).unwrap();
    git(&f.project.path, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-a", "--no-verify", "-m", "实施中"]);
    let err = flow::reopen_design(&mut f.app, &f.project, "001").await.unwrap_err().to_string();
    assert!(err.contains("没有阻塞的任务"), "{err}");
    assert_eq!(f.view().summary.status, "实施中", "没动");
}

/// 测试一步发现测试在写完后被改过（这里是人在终端里改了测试并提交）：不再每次停在同一个错误上，
/// 和实施时一样，任务阻塞、回到实施中，架构师评估，人在卡片里定。
#[tokio::test]
async fn tests_changed_after_writing_are_assessed_in_the_test_step_too() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "测试", "{}", f.view().error);
    // 实现坏了，测试也被改过（提交在需求分支上）
    let dir = worktree(&f);
    let test = std::fs::read_to_string(dir.join("tests/test_a.py")).unwrap();
    write(&dir, "tests/test_a.py", &format!("{test}\n# 人改的\n"));
    write(&dir, "src/a.py", "def f():\n    return 2\n");
    git(&dir, &["add", "-A"]);
    git(&dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--no-verify", "-m", "改测试和实现"]);
    let architect = f.runs("architect");
    let err = format!("{:#}", f.run().await.unwrap_err());
    assert!(err.contains("阻塞"), "{err}");
    let view = f.view();
    assert_eq!(view.summary.status, "实施中", "回到实施中，阻塞卡片在那里");
    let task = view.tasks.iter().find(|t| t.id == "001-1").unwrap();
    assert!(task.blocked.contains("测试或用例在写完后被改过") && task.blocked.contains("tests/test_a.py"), "{:?}", task.blocked);
    assert_eq!(f.runs("architect"), architect + 1, "架构师评估了一次");
    assert!(view.assessment.is_some(), "界面拿得到评估，给卡片");
}

/// 执行中断留下了没提交的改动、或者合并停在一半：界面看得到，能丢弃（中止合并），之后照常继续；不碰主目录和已提交的内容。
#[tokio::test]
async fn leftover_changes_and_a_half_done_merge_can_be_discarded() {
    let mut f = fixture("M", true).await;
    assert!(flow::discard_leftover(&mut f.app, &f.project, "001").await.is_err(), "还没有工作区");
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "测试", "{}", f.view().error);
    assert!(f.view().leftover.is_empty() && !f.view().merging);
    assert!(flow::discard_leftover(&mut f.app, &f.project, "001").await.is_err(), "干净的不用丢");

    // 中断留下的：改了实现、多了个新文件
    let dir = worktree(&f);
    write(&dir, "src/a.py", "def f():\n    return 9\n");
    write(&dir, "src/半截.py", "x = 1\n");
    f.app.append_event("flow_failed", Some(&f.project.id), serde_json::json!({"requirement": "001", "error": "工作区有上一次留下的未提交改动"})).unwrap();
    let view = f.view();
    assert_eq!(view.leftover.len(), 2, "{:?}", view.leftover);
    assert!(!view.error.is_empty());
    assert!(!view.leftover_progress, "有角色写的内容");
    let dropped = flow::discard_leftover(&mut f.app, &f.project, "001").await.unwrap();
    assert_eq!(dropped.len(), 2);
    assert_eq!(git(&dir, &["status", "--porcelain"]), "");
    assert_eq!(std::fs::read_to_string(dir.join("src/a.py")).unwrap(), "def f():\n    return 1\n", "回到最近一次提交");
    let view = f.view();
    assert!(view.leftover.is_empty() && view.error.is_empty(), "停下的原因清掉：{}", view.error);
    assert_eq!(view.summary.status, "测试", "状态不变");

    // 合并停在一半：主分支和需求分支改了同一个文件
    commit_main(&f, &[("src/a.py", "def f():\n    return 3\n")]);
    write(&dir, "src/a.py", "def f():\n    return 4\n");
    git(&dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-a", "--no-verify", "-m", "分支上改"]);
    let head = git(&dir, &["rev-parse", "HEAD"]);
    let _ = Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@t", "merge", "-q", "main"]).current_dir(&dir).output();
    assert!(f.view().merging, "停在合并中");
    flow::discard_leftover(&mut f.app, &f.project, "001").await.unwrap();
    let view = f.view();
    assert!(!view.merging && view.leftover.is_empty());
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]), head, "已提交的不动");
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]), "", "主目录不动");
}

/// 每跑一次单元测试就在仓库外记一行。
fn count_unit_runs(f: &Fixture) -> std::path::PathBuf {
    let log = f.tmp.path().join("unit-runs");
    write(&f.project.path, "tests/test_count.py", &format!("import unittest\n\n\nclass Count(unittest.TestCase):\n    def test_count(self):\n        open({:?}, 'a').write('x\\n')\n", log.display().to_string()));
    log
}

fn commit_all(f: &Fixture) {
    git(&f.project.path, &["add", "-A"]);
    git(&f.project.path, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--no-verify", "-m", "夹具"]);
}

/// scripts/verify 已经包含单元测试时只跑一遍；看不出包含时照旧单独跑，没过一样拦住。
#[tokio::test]
async fn unit_tests_run_once_when_verify_already_covers_them() {
    let mut f = fixture("M", true).await;
    let log = count_unit_runs(&f);
    commit_all(&f);
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "测试", "{}", f.view().error);
    let _ = std::fs::remove_file(&log);
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "待审", "{}", f.view().error);
    assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1, "整套单元测试只跑一遍");

    // verify 不经过入口：单元测试仍然要跑，而且失败会拦住
    let mut f = fixture("M", true).await;
    let log = count_unit_runs(&f);
    write(&f.project.path, "scripts/verify", "#!/bin/sh\nset -eu\n# scripts/check 被注释掉了\necho ok\n");
    commit_all(&f);
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    let dir = worktree(&f);
    write(&dir, "src/a.py", "def f():\n    return 9\n");
    git(&dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-a", "--no-verify", "-m", "改坏"]);
    let _ = std::fs::remove_file(&log);
    f.fake("true", "true", "没改");
    let err = format!("{:#}", f.run().await.unwrap_err());
    assert!(err.contains("单元测试没通过"), "{err}");
    assert!(log.is_file());
}

/// 命令成功但一个测试都没跑到：合在 verify 里跑时也要拦住。
#[tokio::test]
async fn zero_tests_are_still_refused_when_verify_covers_the_unit_gate() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    let dir = worktree(&f);
    for file in ["quality-gates.json", "scripts/check"] {
        let text = std::fs::read_to_string(dir.join(file)).unwrap();
        write(&dir, file, &text.replace(COMMAND, "echo 什么都没测"));
    }
    git(&dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-a", "--no-verify", "-m", "空跑"]);
    f.fake("true", "true", "没改");
    let err = format!("{:#}", f.run().await.unwrap_err());
    assert!(err.contains("没识别到任何已执行的测试"), "{err}");
}

/// 系统检查跑着时点停止：整组进程马上结束，停在原来那一步，不当成“没通过”退给开发；之后能继续。
#[tokio::test]
async fn a_running_check_can_be_stopped_and_continued() {
    let mut f = fixture("M", true).await;
    let (pid, slow) = (f.tmp.path().join("pid"), f.tmp.path().join("slow"));
    write(&f.project.path, "tests/test_slow.py", &format!(
        "import os, subprocess, unittest\n\n\nclass Slow(unittest.TestCase):\n    def test_slow(self):\n        if os.path.exists({:?}):\n            p = subprocess.Popen(['sleep', '300'])\n            open({:?}, 'w').write(str(p.pid))\n            p.wait()\n",
        slow.display().to_string(), pid.display().to_string()
    ));
    commit_all(&f);
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "测试", "{}", f.view().error);
    let runs = f.runs("developer");
    std::fs::write(&slow, "").unwrap();
    let project = f.project.id.clone();
    let stopper = async {
        while std::fs::read_to_string(&pid).unwrap_or_default().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(crewforge_studio::session::stop(&project, "001"), "检查时停得掉");
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(120), async { tokio::join!(f.run(), stopper) }).await.expect("停止后马上返回");
    assert!(format!("{:#}", result.unwrap_err()).contains("已由你停止"));
    let child = std::fs::read_to_string(&pid).unwrap();
    // 被杀掉的孤儿进程由系统回收，留一点时间
    let gone = || !Command::new("ps").args(["-p", child.trim()]).output().unwrap().status.success();
    for _ in 0..100 {
        if gone() { break; }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(gone(), "测试起的子进程也结束了");
    assert_eq!(f.view().summary.status, "测试", "停在原来那一步");
    assert_eq!(f.runs("developer"), runs, "没有退给开发");
    assert!(!crewforge_studio::session::stop(&project, "001"), "没有在跑的，停止要说明");
    let log = crewforge_studio::transcript::read(f.app.root(), &project, "001", 1000).unwrap();
    let last = log.iter().rev().find(|e| e.kind.starts_with("check_")).unwrap();
    assert_eq!((last.kind.as_str(), last.data["error"].as_str()), ("check_end", Some("已由你停止")));

    std::fs::remove_file(&slow).unwrap();
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "待审", "{}", f.view().error);
}

/// 只剩系统没存上的进度时认得出来（界面说清内容没丢）；混进任何别的改动就不算。
#[tokio::test]
async fn leftover_progress_is_told_apart_from_written_content() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    let dir = worktree(&f);
    let edit = |glob: &str, from: &str, to: &str| {
        let path = std::fs::read_dir(dir.join(glob)).unwrap().map(|e| e.unwrap().path()).find(|p| p.file_name().unwrap().to_string_lossy().starts_with("001-")).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(from), "{text}");
        std::fs::write(path, text.replacen(from, to, 1)).unwrap();
    };
    assert!(!f.view().leftover_progress, "干净的不算");
    edit("docs/需求", "状态：测试", "状态：测试\n批准：2026-12-24");
    edit("docs/任务", "- [x] 001-1", "- [~] 001-1");
    let view = f.view();
    assert!(view.leftover_progress && view.leftover.len() == 2, "{:?}", view.leftover);
    let err = format!("{:#}", f.run().await.unwrap_err());
    assert!(err.contains("还没提交") && err.contains("docs/需求/001-退款.md") && !err.contains("worktrees"), "不甩内部路径：{err}");

    edit("docs/任务", "实现（", "实现别的（");
    assert!(!f.view().leftover_progress, "任务内容变了");
    edit("docs/任务", "实现别的（", "实现（");
    edit("docs/需求", "级别：M", "级别：S");
    assert!(!f.view().leftover_progress, "需求内容变了");
    edit("docs/需求", "级别：S", "级别：M");
    assert!(f.view().leftover_progress);
    write(&dir, "src/新.py", "x = 1\n");
    assert!(!f.view().leftover_progress, "有新文件");
    std::fs::remove_file(dir.join("src/新.py")).unwrap();

    flow::discard_leftover(&mut f.app, &f.project, "001").await.unwrap();
    assert!(f.view().error.is_empty());
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "待审", "清掉后能接着走");
}

/// 写完用例后别的需求先合进来：它带来的用例和测试不算这个需求改的，不会误报“写完后被改过”；开发去改它们照样拦下、还原。
#[tokio::test]
async fn what_main_brings_in_is_not_counted_as_changed_tests() {
    let mut f = fixture("M", true).await;
    commit_main(&f, &[("tests/test_a.py", TEST)]);
    let ready = git(&f.project.path, &["rev-parse", "HEAD"]);
    git(&f.project.path, &["branch", "req/001"]);
    f.app.append_event("tests_ready", Some(&f.project.id), serde_json::json!({"requirement": "001", "commit": ready})).unwrap();
    commit_main(&f, &[
        ("docs/用例/别的.md", "# 别的\n\n## C-别的-001 别的需求的用例\n类型：集成　验证：自动　需求：001\n\n应当允许。\n"),
        ("tests/test_other.py", PASSING_TEST),
    ]);
    f.fake("true", IMPLEMENT, "完成");
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "测试", "{}", f.view().error);
    assert!(worktree(&f).join("docs/用例/别的.md").is_file(), "主分支并进来了");

    // 开发改主分支带来的测试：还原成主分支的样子，不是删掉
    let dir = worktree(&f);
    write(&dir, "src/a.py", "def f():\n    return 9\n");
    git(&dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-a", "--no-verify", "-m", "改坏"]);
    f.fake("true", &format!("{IMPLEMENT}; echo '# 改了' >> tests/test_other.py"), "完成");
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "待审", "{}", f.view().error);
    assert_eq!(std::fs::read_to_string(dir.join("tests/test_other.py")).unwrap(), PASSING_TEST);
}

/// 两边同时跑就会失败的测试（像抢同一个端口）：同一个项目里排队跑，谁都不受影响。
#[tokio::test]
async fn tests_of_one_project_never_run_at_the_same_time() {
    let mut f = fixture("M", true).await;
    let port = f.tmp.path().join("port");
    write(&f.project.path, "tests/test_port.py", &format!(
        "import os, time, unittest\n\n\nclass Port(unittest.TestCase):\n    def test_port(self):\n        os.close(os.open({0:?}, os.O_CREAT | os.O_EXCL))\n        time.sleep(2)\n        os.remove({0:?})\n",
        port.display().to_string()
    ));
    commit_all(&f);
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "测试", "{}", f.view().error);
    let runs = f.runs("developer");
    let mut other = AppData::open(f.app.root().to_path_buf()).unwrap();
    let project = f.project.clone();
    let (cases, tested) = tokio::join!(crewforge_studio::cases::run(&mut other, &project, &crewforge_studio::cases::Scope::All, &Quiet), f.run());
    cases.unwrap();
    tested.unwrap();
    assert_eq!((f.view().summary.status.as_str(), f.runs("developer")), ("待审", runs), "一次就过，没有退给开发");
    let log = crewforge_studio::transcript::read(f.app.root(), &f.project.id, "001", 1000).unwrap();
    assert!(log.iter().any(|e| e.kind == "check_start" && e.data["waiting"] == true), "界面看得到在排队");
}

/// 两个需求同时点合并：后一个等前一个合完，并入它的结果再检查、再合。
#[tokio::test]
async fn merges_accepted_together_go_one_after_another() {
    let mut f = fixture("M", true).await;
    let repo = Repo::open(&f.project.path).unwrap();
    repo.create_requirement(&NewRequirement { name: "换货".into(), level: "M".into(), ..Default::default() }).unwrap();
    write(&f.project.path, "docs/用例/换货.md", "# 换货\n\n## C-换货-001 可换货\n类型：单元　验证：自动　需求：002\n\n应当允许。\n");
    write(&f.project.path, "docs/任务/002-换货.md", "# 002 换货 任务\n\n- [ ] 002-1 实现（C-换货-001）\n\n## 进度\n");
    repo.set_requirement_status("002", flow::READY).unwrap();
    commit_all(&f);
    f.fake(
        "mkdir -p tests; case \"$PWD\" in */002) sed 's/退款/换货/; s/src\\.a/src.b/' \"$T/test.py\" > tests/test_b.py ;; *) cp \"$T/test.py\" tests/test_a.py ;; esac",
        "mkdir -p src; case \"$PWD\" in */002) o=b ;; *) o=a ;; esac; printf 'def f():\\n    return 1\\n' > src/$o.py",
        "完成",
    );
    let mut other = AppData::open(f.app.root().to_path_buf()).unwrap();
    for id in ["001", "002"] {
        for _ in 0..2 {
            implement::run(&mut f.app, &f.project, id, &Deny, &Quiet).await.unwrap();
        }
        assert_eq!(flow::view(&f.app, &f.project, id).unwrap().summary.status, "待审");
    }
    let maps = format!("mkdir -p docs; {}", MAPS);
    write(f.tmp.path(), "maps.sh", &maps);
    let (a, b) = tokio::join!(
        implement::accept(&mut f.app, &f.project, "001", &Deny, &Quiet),
        implement::accept(&mut other, &f.project, "002", &Deny, &Quiet)
    );
    a.unwrap();
    b.unwrap();
    let ancestor = |a: &str, b: &str| Command::new("git").current_dir(&f.project.path).args(["merge-base", "--is-ancestor", a, b]).status().unwrap().success();
    assert!(ancestor("req/001", "req/002") || ancestor("req/002", "req/001"), "后合的一个先并入了前一个");
    assert!(f.project.path.join("src/a.py").is_file() && f.project.path.join("src/b.py").is_file());
}

/// 任务做完了，测试因为运行环境没过（端口被占、服务没开），开发说不是实现的问题：可以什么都不改直接重跑，
/// 不再经过开发和测试角色来回打转；架构师也能推荐它。
#[tokio::test]
async fn a_finished_task_blocked_by_the_environment_can_just_rerun_the_tests() {
    let mut f = fixture("M", true).await;
    let service = f.tmp.path().join("service");
    write(&f.project.path, "tests/test_env.py", &format!("import os, unittest\n\n\nclass Env(unittest.TestCase):\n    def test_env(self):\n        self.assertTrue(os.path.exists({:?}))\n", service.display().to_string()));
    commit_all(&f);
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.run().await.unwrap();
    assert_eq!(f.view().summary.status, "测试", "{}", f.view().error);
    assert!(!f.view().retest, "没有阻塞的任务");
    f.fake(WRITE_TEST, "true", "测试有误：不是测试的问题，是服务没开");
    f.run().await.unwrap_err();
    let view = f.view();
    assert!(view.summary.status == "实施中" && view.retest, "任务做完过，只差测试");
    let asked = f.app.events().unwrap().events.into_iter().rev().find(|e| e.kind == "run_started" && e.data["role"] == "architect").unwrap();
    assert!(asked.data["instruction"].as_str().unwrap().contains("重跑测试"), "架构师知道有这个选择");

    std::fs::write(&service, "").unwrap();
    let runs = (f.runs("developer"), f.runs("tester"));
    implement::retest(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    let view = f.view();
    assert_eq!((view.summary.status.as_str(), view.tasks[0].state.as_str(), view.error.as_str()), ("待审", "完成", ""));
    assert_eq!((f.runs("developer"), f.runs("tester")), runs, "没有再找开发和测试");
}

/// 合并前的关口：提出人定过的事没落实、没经三方核对确认的，不合并，回到核对；都齐了照常合并。
#[tokio::test]
async fn decisions_not_carried_out_block_the_merge() {
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    for _ in 0..2 {
        f.run().await.unwrap();
    }
    assert_eq!(f.view().summary.status, "待审", "{}", f.view().error);
    let dir = worktree(&f);
    let save = |design: &str| {
        write(&dir, "docs/设计/001-退款.md", design);
        let path = dir.join("docs/需求/001-退款.md");
        let text = std::fs::read_to_string(&path).unwrap().replace("状态：核对", "状态：待审");
        std::fs::write(path, text).unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--no-verify", "-m", "夹具"]);
    };
    let asked = "# 退款\n\n## 待提出人决定\n\n### D1 文字\n- 问题：不一样\n- 选项A：改（推荐）\n- 选项B：不改\n- 影响：用例\n";
    let decided = format!("{asked}- 决定：选项A：改（提出人，2026-12-25）\n");
    let done = format!("{decided}- 落实：C-退款-001\n");
    for (design, want) in [(asked.to_string(), "没定"), (decided, "D1 还没有落实"), (done.clone(), "D1 还没有经三方核对")] {
        save(&design);
        let error = implement::accept(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap_err().to_string();
        assert!(error.contains("不能合并") && error.contains(want), "{error}");
        assert_eq!(f.view().summary.status, "核对", "回到能补上的那一步");
        assert!(!f.main_has("src/a.py"));
    }
    save(&done);
    f.app.append_event("check", Some(&f.project.id), serde_json::json!({"requirement": "001", "results": [], "decisions": {"D1": true}})).unwrap();
    implement::accept(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
    assert_eq!(f.view().summary.status, "完成");
    assert!(f.main_has("src/a.py"));
}

/// 搭骨架时测试清单一起写好、验证过；写不好的不挡住骨架，去掉它并说明原因。
#[tokio::test]
async fn a_scaffold_comes_with_a_verified_test_manifest() {
    use crewforge_studio::unit;
    let lister = "import sys, unittest\nfor s in unittest.defaultTestLoader.discover('tests'):\n    for c in s:\n        for t in c:\n            print(t.id())\n";
    let manifest = |one: &str| serde_json::json!({"suites": [{"name": "全部", "list": {"command": ["python3", "-B", "src/list_tests.py"], "pattern": "^(?P<name>test_\\S+)$"},
        "one": ["python3", "-B", "-m", "unittest", "-v", one], "results": {"pattern": "^(?P<name>\\w+ \\(\\S+\\)).*\\.\\.\\. (?P<result>\\w+)$", "passed": ["ok"]}}]}).to_string();
    // unittest -v 打印的名字和列出来的写法不同，认结果的正则得对上：这里先故意写成对不上的
    let good = serde_json::json!({"suites": [{"name": "全部", "list": {"command": ["python3", "-B", "src/list_tests.py"], "pattern": "^(?P<name>test_\\S+)$"},
        "one": ["python3", "-B", "src/run_one.py", "{name}"], "results": {"pattern": "^(?P<name>\\S+) => (?P<result>\\w+)$", "passed": ["ok"]}}]}).to_string();
    let run_one = "import sys, unittest\ntry:\n    s = unittest.defaultTestLoader.discover('tests')\n    all = [t for a in s for c in a for t in c]\n    pick = [t for t in all if t.id() == sys.argv[1]]\nexcept Exception:\n    pick = []\nfor t in pick:\n    r = t.run(); print(t.id(), '=>', 'ok' if r.wasSuccessful() else 'FAILED')\nsys.exit(0 if pick else 1)\n";
    for (fixed, want_ready) in [(good.as_str(), true), (manifest("{name}").as_str(), false)] {
        let mut f = fixture("架构", false).await;
        let wired = f.tmp.path().join("wired");
        for path in ["quality-gates.json", "knowledge-map.json", "scripts/check"] {
            write(&wired, path, &std::fs::read_to_string(f.project.path.join(path)).unwrap());
        }
        wire(&wired);
        write(&wired, "bad.json", &manifest("{name}"));
        write(&wired, "fixed.json", fixed);
        write(&wired, "src/list_tests.py", lister);
        write(&wired, "src/run_one.py", run_one);
        write(f.tmp.path(), "scaffold.sh", "cp \"$T/wired/quality-gates.json\" \"$T/wired/knowledge-map.json\" .; cp \"$T/wired/scripts/check\" scripts/; mkdir -p tests src; cp \"$T/wired/tests/test_smoke.py\" tests/; cp \"$T/wired/src/\"* src/; cp \"$T/wired/bad.json\" unit-tests.json\n");
        f.fake("exit 1", "exit 1", "完成");
        // 退回时改成另一份
        let script = f.tmp.path().join("fake");
        let text = std::fs::read_to_string(&script).unwrap().replace("case \"$line\" in *亲自搭*)", "case \"$line\" in *测试清单还不能用*) cp \"$T/wired/fixed.json\" unit-tests.json ;; *亲自搭*)");
        std::fs::write(&script, text).unwrap();
        f.run().await.unwrap();
        assert_eq!(f.view().summary.status, "待审", "{}", f.view().error);
        let dir = worktree(&f);
        assert_eq!(dir.join("unit-tests.json").is_file(), want_ready);
        assert_eq!(git(&dir, &["status", "--porcelain"]), "");
        implement::accept(&mut f.app, &f.project, "001", &Deny, &Quiet).await.unwrap();
        assert_eq!(f.view().summary.status, "完成", "{}", f.view().error);
        if want_ready {
            // 测试列表在后台更新，这里等它列完
            unit::refresh(&f.app, &f.project, "").await.unwrap();
        }
        let view = unit::view(&f.app, &f.project).await.unwrap();
        assert_eq!(view.ready, want_ready);
        if want_ready {
            assert!(!view.suites[0].modules[0].groups[0].tests.is_empty(), "合并后测试页直接能用");
        } else {
            assert!(view.error.contains("没能写好测试清单") && view.wired, "说清楚，之后可以再整理：{}", view.error);
        }
    }
}

/// 需求完成后，在它的流程会话里接着说：续开发原来的会话，检查通过合进主分支，需求仍是完成。
#[tokio::test]
async fn a_finished_requirement_can_be_talked_to_and_changed() {
    use crewforge_studio::vibe;
    let mut f = fixture("M", true).await;
    f.fake(WRITE_TEST, IMPLEMENT, "完成");
    f.finish().await.unwrap();
    assert_eq!(f.view().summary.status, "完成", "{}", f.view().error);
    let last = |f: &Fixture, kind: &str| f.app.events().unwrap().events.into_iter().rev().find(|e| e.kind == kind && e.data["role"] == "developer").unwrap().data;
    let before = last(&f, "session_ready");

    f.fake("exit 1", "printf '%s' \"$line\" > \"$T/prompt\"; echo '# 说明' >> src/a.py", "加好了");
    vibe::send(&mut f.app, &f.project, "001", Role::Developer, "加个注释", &Deny, &Quiet).await.unwrap();
    // 续的会话里还留着“不能改测试和用例”的分工，要在话里写明不再适用
    let sent = std::fs::read_to_string(f.tmp.path().join("prompt")).unwrap();
    assert!(sent.contains("都不再适用") && sent.contains("加个注释"), "{sent}");
    let after = last(&f, "run_started");
    assert!(after["resumed"] == true && after["session_id"] == before["session_id"] && after["target"] == before["target"], "{after}");
    let view = vibe::view(&f.app, &f.project, "001", "").unwrap();
    assert_eq!((view.status.as_str(), view.error.as_str()), (vibe::OPEN, ""), "{}", view.reason);
    assert!(std::fs::read_to_string(f.project.path.join("src/a.py")).unwrap().contains("# 说明"));
    assert_eq!((f.view().summary.status.as_str(), f.view().error.as_str()), ("完成", ""));
    vibe::archive(&mut f.app, &f.project, "001", true).await.unwrap();
    assert_eq!(vibe::archived_requirements(&f.app, &f.project).unwrap(), ["001"]);
    vibe::send(&mut f.app, &f.project, "001", Role::Developer, "再加一行", &Deny, &Quiet).await.unwrap();
    assert!(vibe::archived_requirements(&f.app, &f.project).unwrap().is_empty(), "接着聊就放回列表");
    // 普通对话的编号不受需求号影响
    assert_eq!(vibe::create(&mut f.app, &f.project, "001").unwrap(), "v1");
}
