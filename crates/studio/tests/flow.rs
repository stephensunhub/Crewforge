//! 假 CLI 走完 spec 流程：一句需求 → 设计 → 用例和测试 → 批准并拆任务 → 三方核对。git 和项目检查用真的。

mod running;

use crewforge_engine::provider::claude::{AgentEvent, ApprovalRequest, Decision};
use crewforge_store::app::{AppData, Project};
use crewforge_store::repo::Repo;
use crewforge_studio::files;
use crewforge_studio::tidy;
use crewforge_studio::flow::{self, Observer, Proposal};
use crewforge_studio::role::Role;
use crewforge_studio::session::Approver;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;

struct Deny;
impl Approver for Deny {
    async fn ask(&self, _: Role, _: &ApprovalRequest, _: &str) -> Decision {
        Decision::Deny("不允许".into())
    }
}

#[derive(Default)]
struct Roles(Mutex<Vec<&'static str>>);
impl Observer for Roles {
    fn event(&self, role: Role, event: &AgentEvent) {
        if matches!(event, AgentEvent::Result(_)) {
            self.0.lock().unwrap().push(role.name());
        }
    }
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

const ARCHITECT: &str = "mkdir -p docs/设计; echo '# 退款' > docs/设计/001-退款.md";
const TESTER: &str = "mkdir -p docs/用例 tests; printf '# 退款\\n\\n## C-退款-001 可退款\\n类型：集成　验证：自动　需求：001\\n\\n应当允许。\\n' > docs/用例/退款.md; printf '# C-退款-001\\n' > tests/test_refund.py";
/// 开发核对时提出问题（自己给出回复；macOS 的 sh 里 echo 会把 \\n 变成换行，所以用 printf）
const PROBLEM: &str = "printf '%s\\n' '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"有问题\\n测试的期望值写反了，建议测试改\",\"usage\":{}}'; exit 0";
const SPLIT: &str = "mkdir -p docs/任务; printf '# 001 退款 任务\\n\\n- [ ] 001-1 实现（C-退款-001）\\n\\n## 进度\\n' > docs/任务/001-退款.md";

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = AppData::open(tmp.path().join("data")).unwrap();
    let company = app.create_company("公司", "").unwrap();
    let project = app.create_project(&company.id, "商店", "算退款", &tmp.path().join("shop")).unwrap();
    require_trailer(&project.path);
    Fixture { tmp, app, project }
}

impl Fixture {
    /// 按系统提示里的角色分别执行。
    fn fake(&self, architect: &str, developer: &str, tester: &str, split: &str) {
        let script = format!(
            "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" >> '{log}'\necho '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"x\"}}'\n\
             case \"$*\" in\n*你是架构师*) case \"$line\" in *拆成任务*) {split} ;; *) {architect} ;; esac ;;\n*你是测试*) {tester} ;;\n*你是开发*) {developer} ;;\nesac\n\
             echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"核对通过\",\"usage\":{{}}}}'\n",
            log = self.tmp.path().join("messages").display()
        );
        let path = self.tmp.path().join("fake");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let toml: String = Role::ALL.iter().map(|r| format!("[{}]\nprogram = \"{}\"\n", r.key(), path.display())).collect();
        std::fs::write(self.app.root().join("roles.toml"), toml).unwrap();
    }

    /// 在需求分支上直接改状态，模拟停在某一步（含旧流程的状态）。
    fn set_status(&self, from: &str, to: &str) {
        let worktree = crewforge_engine::workspace::WorkspaceManager::new(self.app.root()).worktree_path(&self.project.path, "001");
        let path = std::fs::read_dir(worktree.join("docs/需求")).unwrap().next().unwrap().unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(&format!("状态：{from}")), "{text}");
        std::fs::write(&path, text.replace(&format!("状态：{from}"), &format!("状态：{to}"))).unwrap();
        git(&worktree, &["add", "-A"]);
        git(&worktree, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--no-verify", "-m", "模拟状态"]);
    }

    fn messages(&self) -> String {
        std::fs::read_to_string(self.tmp.path().join("messages")).unwrap_or_default()
    }

    fn view(&self) -> flow::View {
        flow::view(&self.app, &self.project, "001").unwrap()
    }

    fn main_has(&self, path: &str) -> bool {
        self.project.path.join(path).is_file()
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
async fn every_step_stops_and_waits_for_the_next_continue() {
    let mut f = fixture();
    f.fake(ARCHITECT, "true", TESTER, SPLIT);
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "7 天内可以退款").await.unwrap();
    assert_eq!(f.view().summary.status, "设计");
    let roles = |seen: &Roles| seen.0.lock().unwrap().clone();

    // 设计：架构师；停下
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "用例", "{}", view.error);
    assert_eq!(roles(&seen), ["架构师"], "一次只做一步");
    assert_eq!(view.designs[0].path, "docs/设计/001-退款.md");
    assert!(view.cases.is_empty());

    // 写用例+测试：测试；停下
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "拆任务", "{}", view.error);
    assert_eq!(roles(&seen), ["架构师", "测试"]);
    assert_eq!(view.cases[0].path, "docs/用例/退款.md");
    assert!(view.requirement.content.contains("改动设计：[001-退款](../设计/001-退款.md)"), "{}", view.requirement.content);
    assert!(view.requirement.content.contains("改动用例：C-退款-001"));
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, "001");
    assert!(worktree.join("tests/test_refund.py").is_file(), "测试也写了");

    // 拆任务：点继续就是通过了设计、用例和测试；架构师拆任务；停在核对
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "核对", "{}", view.error);
    assert_eq!(roles(&seen), ["架构师", "测试", "架构师"]);
    assert!(view.checks.is_empty());

    // 三方核对：架构师、测试、开发都只看不改，都通过就任务就绪
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "待实施", "{}", view.error);
    assert_eq!(roles(&seen), ["架构师", "测试", "架构师", "架构师", "测试", "开发"]);
    assert_eq!(view.checks.iter().map(|c| (c.role.as_str(), c.ok)).collect::<Vec<_>>(), [("架构师", true), ("测试", true), ("开发", true)]);
    assert!(f.messages().contains("任务清单 docs/任务/001-退款.md"), "核对时看任务清单");
    assert_eq!(view.tasks.len(), 1);
    assert_eq!(view.tasks[0].cases, ["C-退款-001"]);
    assert!(view.requirement.content.contains("\n批准：20"));
    // 红着的测试和设计、用例一起留在需求分支上，不提前进主分支
    for path in ["docs/设计/001-退款.md", "docs/用例/退款.md", "docs/任务/001-退款.md", "tests/test_refund.py"] {
        assert!(!f.main_has(path), "{path} 不该提前进主分支");
        assert!(worktree.join(path).is_file(), "分支上缺少 {path}");
    }
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]), "");
    // 任务就绪后再点“继续”不会重做拆任务和核对
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "待实施");
    assert_eq!(roles(&seen).len(), 6);
}

#[tokio::test]
async fn an_old_requirement_waiting_for_approval_continues_as_splitting_tasks() {
    // 旧流程停在“待批准”的需求（设计、复核、用例都做完）：现在从“拆任务”接着做
    let mut f = fixture();
    f.fake(ARCHITECT, "true", TESTER, SPLIT);
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    for _ in 0..2 {
        flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    }
    for old in ["待批准", "复核"] {
        // 旧流程停在“复核”、已经写了用例的需求：复核这一步没有了，也从“拆任务”接着做
        f.set_status("拆任务", old);
        assert_eq!(f.view().summary.status, old);
        flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
        assert_eq!(f.view().summary.status, "核对", "{}", f.view().error);
        // 回到拆任务前再试另一个旧状态
        f.set_status("核对", "拆任务");
    }
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "待实施", "{}", f.view().error);
}

#[tokio::test]
async fn check_problems_stop_for_the_person_and_a_revision_is_checked_again() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    f.fake(ARCHITECT, PROBLEM, TESTER, SPLIT);
    for _ in 0..3 {
        flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    }
    assert_eq!(f.view().summary.status, "核对", "{}", f.view().error);

    // 开发提出问题：停下等人，不进任务就绪
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "核对有问题", "{}", view.error);
    assert_eq!(view.checks.iter().map(|c| (c.role.as_str(), c.ok)).collect::<Vec<_>>(), [("架构师", true), ("测试", true), ("开发", false)]);
    assert!(view.checks[2].text.contains("测试的期望值写反了"));

    // 交给测试改：核对意见一起带上；改完回到核对，测试的提交重新记下
    let before = f.app.events().unwrap().events.iter().filter(|e| e.kind == "tests_ready").count();
    f.fake(ARCHITECT, "true", "printf '# C-退款-001 改过\n' > tests/test_refund.py", SPLIT);
    flow::revise(&mut f.app, &f.project, "001", Role::Tester, "按开发说的改测试", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "核对", "{}", f.view().error);
    assert!(f.messages().contains("三方核对提出的问题") && f.messages().contains("测试的期望值写反了"), "改的人看得到核对意见");
    let events = f.app.events().unwrap().events;
    let ready: Vec<_> = events.iter().filter(|e| e.kind == "tests_ready").collect();
    assert_eq!(ready.len(), before + 1, "改过的测试以改后的为准");
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, "001");
    assert_eq!(ready.last().unwrap().data["commit"], git(&worktree, &["rev-parse", "HEAD~1"]), "记的是测试改完的提交（之后只改了状态）");

    // 再核对一轮：还是有问题，人决定不改，点继续进入任务就绪
    f.fake(ARCHITECT, PROBLEM, "true", SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "核对有问题");
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "待实施", "{}", f.view().error);
    // 任务就绪后不能再改
    assert!(flow::revise(&mut f.app, &f.project, "001", Role::Architect, "太晚了", &Deny, &seen).await.is_err());
}

#[tokio::test]
async fn failures_stop_the_flow_and_can_be_continued() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();

    // 架构师什么都没写：停在设计
    f.fake("true", "true", TESTER, SPLIT);
    assert!(flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.is_err());
    let view = f.view();
    assert_eq!(view.summary.status, "设计");
    assert!(view.error.contains("没有写设计"), "{}", view.error);
    assert!(!f.messages().contains("上一次停下的原因"));

    // 设计、用例和测试、任务都好了，到了核对：核对的开发动了文件：不提交、撤掉，停在核对
    f.fake(ARCHITECT, "true", TESTER, SPLIT);
    for _ in 0..3 {
        flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    }
    f.fake(ARCHITECT, "echo x > 乱改.py; echo 改 >> docs/设计/001-退款.md", "true", SPLIT);
    assert_eq!(f.view().summary.status, "核对");
    assert!(flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.is_err());
    assert_eq!(f.view().summary.status, "核对");
    assert!(f.messages().contains("上一次停下的原因"), "继续时告诉角色上次为什么停下");

    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, "001");
    assert_eq!(git(&worktree, &["status", "--porcelain"]), "", "核对时的改动撤掉了，下一次从架构师开始也不会被挡住");

    f.fake(ARCHITECT, "true", "true", SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!((f.view().summary.status.as_str(), f.view().error.as_str()), ("待实施", ""));
}

#[tokio::test]
async fn only_problems_with_the_work_are_told_to_the_next_run() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();

    // CLI 中途退出：界面显示原因，但不告诉角色
    f.fake("exit 1", "true", TESTER, SPLIT);
    assert!(flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.is_err());
    assert!(f.view().error.contains("返回结果前退出"), "{}", f.view().error);
    f.fake("true", "true", TESTER, SPLIT);
    assert!(flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.is_err());
    assert!(!f.messages().contains("上一次停下的原因"));

    // 交的东西不合格之后又没跑起来：原来的原因仍要告诉角色
    f.fake("exit 1", "true", TESTER, SPLIT);
    assert!(flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.is_err());
    std::fs::remove_file(f.tmp.path().join("messages")).unwrap();
    f.fake(ARCHITECT, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    let messages = f.messages();
    assert!(messages.contains("没有写设计") && !messages.contains("返回结果前退出"), "{messages}");
    assert_eq!(messages.matches("上一次停下的原因").count(), 1, "后面的步骤不再带：{messages}");
}

#[tokio::test]
async fn revise_before_splitting_and_refuse_to_continue_when_checks_fail() {
    let mut f = fixture();
    let seen = Roles::default();
    f.fake(ARCHITECT, "true", TESTER, SPLIT);
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    for _ in 0..2 {
        flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    }
    assert_eq!(f.view().summary.status, "拆任务");

    // 改出一个坏链接：点继续（相当于通过）时被项目自己的检查拦住
    f.fake("echo '见 [没有](不存在.md)' >> docs/设计/001-退款.md", "true", TESTER, SPLIT);
    flow::revise(&mut f.app, &f.project, "001", Role::Architect, "加个链接", &Deny, &seen).await.unwrap();
    let error = flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap_err().to_string();
    assert!(error.contains("链接指向不存在的文件"), "{error}");
    assert_eq!(f.view().summary.status, "拆任务");

    f.fake("echo '# 退款' > docs/设计/001-退款.md", "true", TESTER, "true");
    flow::revise(&mut f.app, &f.project, "001", Role::Architect, "去掉链接", &Deny, &seen).await.unwrap();
    // 通过了，但拆任务时架构师没写出清单：停在拆任务，还能改
    assert!(flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.is_err());
    assert_eq!(f.view().summary.status, "拆任务");
    assert!(!f.main_has("docs/设计/001-退款.md"), "设计不提前进主分支");

    f.fake(ARCHITECT, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "核对");
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "待实施");
    // 任务就绪之后不能再改设计、用例和测试
    assert!(flow::revise(&mut f.app, &f.project, "001", Role::Tester, "太晚了", &Deny, &seen).await.is_err());
}

/// 目录页：忽略的不列、分支工作区标出改动、读不出工作区之外。
#[tokio::test]
async fn project_files_are_listed_and_read_only_inside_the_workspace() {
    let mut f = fixture();
    f.fake(ARCHITECT, "true", TESTER, SPLIT);
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    flow::advance(&mut f.app, &f.project, "001", &Deny, &Roles::default()).await.unwrap();
    std::fs::write(f.project.path.join(".gitignore"), "ignored/\n").unwrap();
    std::fs::create_dir_all(f.project.path.join("ignored")).unwrap();
    std::fs::write(f.project.path.join("ignored/x.txt"), "x").unwrap();
    std::fs::write(f.project.path.join("data.bin"), [0u8, 1, 2]).unwrap();
    std::os::unix::fs::symlink(f.tmp.path(), f.project.path.join("outside")).unwrap();
    std::fs::write(f.tmp.path().join("secret"), "s").unwrap();
    let root = f.app.root().to_path_buf();

    let main = files::list(&root, &f.project, "").await.unwrap();
    assert!(main.files.contains(&"AGENTS.md".to_string()) && main.files.contains(&"data.bin".to_string()));
    assert!(!main.files.iter().any(|p| p.starts_with("ignored/") || p.starts_with(".git/")), "{:?}", main.files);
    assert!(!main.files.contains(&"docs/设计/001-退款.md".to_string()), "还没批准的设计不在主目录");

    let branch = files::list(&root, &f.project, "001").await.unwrap();
    assert!(branch.changed.contains(&"docs/设计/001-退款.md".to_string()), "{:?}", branch.changed);
    assert!(files::read(&root, &f.project, "001", "docs/设计/001-退款.md").unwrap().text.contains("退款"));
    assert_eq!(files::read(&root, &f.project, "", "data.bin").unwrap().note, "不是文本文件");

    for bad in ["../secret", "outside/secret", ".git/config", "没有.md"] {
        assert!(files::read(&root, &f.project, "", bad).is_err(), "{bad}");
    }
    assert!(files::list(&root, &f.project, "../x").await.is_err());

    // 变更：和主分支分开以后改的，新文件、没提交的都算；主分支后来的不算
    let tree = crewforge_engine::workspace::WorkspaceManager::new(&root).worktree_path(&f.project.path, "001");
    std::fs::write(tree.join("新 文件.txt"), "一\n二\n").unwrap();
    std::fs::write(tree.join("AGENTS.md"), "改了\n").unwrap();
    std::fs::write(f.project.path.join("主分支的.txt"), "x\n").unwrap();
    git(&f.project.path, &["add", "主分支的.txt"]);
    git(&f.project.path, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "主分支"]);
    let changed = files::changes(&root, &f.project, "001").await.unwrap();
    let of = |path: &str| changed.iter().find(|c| c.path == path).unwrap_or_else(|| panic!("没有 {path}：{changed:?}"));
    assert_eq!((of("新 文件.txt").status, of("新 文件.txt").added, of("新 文件.txt").text.as_str()), ("新增", 2, "+一\n+二\n"));
    assert!(of("AGENTS.md").status == "修改" && of("AGENTS.md").added == 1 && of("AGENTS.md").removed > 1 && of("AGENTS.md").text.starts_with("@@"));
    assert_eq!(of("docs/设计/001-退款.md").status, "新增", "提交过的也算");
    assert!(changed.iter().all(|c| c.path != "主分支的.txt"));
    let main = files::changes(&root, &f.project, "").await.unwrap();
    assert!(main.iter().any(|c| c.path == "data.bin" && c.text.is_empty() && !c.note.is_empty()), "{main:?}");
    std::fs::remove_file(tree.join("新 文件.txt")).unwrap();
    git(&tree, &["checkout", "-q", "AGENTS.md"]);

    // 搜索：已跟踪的和没忽略的新文件能搜到；被忽略的、二进制、符号链接指向的都不出现
    std::fs::write(f.project.path.join("新文件.txt"), "第一行\nHello 退款流程\n").unwrap();
    std::fs::write(f.project.path.join("ignored/y.txt"), "退款流程").unwrap();
    std::fs::write(f.tmp.path().join("secret"), "退款流程").unwrap();
    std::os::unix::fs::symlink(f.tmp.path().join("secret"), f.project.path.join("link.txt")).unwrap();
    let found = files::search(&root, &f.project, "", "退款流程").await.unwrap();
    assert_eq!(found.hits, [files::Hit { path: "新文件.txt".into(), line: 2, text: "Hello 退款流程".into() }]);
    assert!(files::search(&root, &f.project, "", "hello 退款").await.unwrap().hits.len() == 1, "不分大小写");
    assert!(files::search(&root, &f.project, "", "绝对不存在的字").await.unwrap().hits.is_empty());
    assert!(files::search(&root, &f.project, "", "-x").await.unwrap().hits.is_empty(), "以 - 开头也只是一段字");
    assert!(files::search(&root, &f.project, "", "退").await.is_err(), "太短");
    assert!(files::search(&root, &f.project, "009", "退款").await.is_err());
    assert!(files::search(&root, &f.project, "001", "退款").await.unwrap().hits.iter().any(|h| h.path.starts_with("docs/设计/")), "分支工作区里看得到未合并的设计");
    let many: String = (0..250).map(|i| format!("需要找的词 {i}\n")).collect();
    std::fs::write(f.project.path.join("很多.txt"), many).unwrap();
    let found = files::search(&root, &f.project, "", "需要找的词").await.unwrap();
    assert!(found.truncated && found.hits.len() == 200);
    assert!(files::list(&root, &f.project, "009").await.is_err());
}

/// 架构师回复“需要拆需求”后直接结束。
const SUGGEST: &str = r#"printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"需要拆需求：两件事能分开上线\n- 退款：7 天内可退\n- 开(发)票：可以开票\n\n**为什么要拆**\n- 第一件改的是业务规则：要提出人拍板","usage":{}}'; exit 0"#;

#[tokio::test]
async fn two_things_in_one_requirement_are_split_after_confirmation() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款和开票", "L", "退款，还要开票").await.unwrap();
    assert!(flow::confirm_split(&mut f.app, &f.project, "001", None).await.is_err(), "没建议过不能拆");

    f.fake(SUGGEST, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "待确认拆分", "{}", view.error);
    assert_eq!(view.proposals.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["退款", "开发票"], "名称里不能进文件名的字符去掉");
    assert!(view.designs.is_empty());

    // 主目录有没提交的改动时拆不了：一个新需求都不建，改好后再点不会重复
    let readme = f.project.path.join("AGENTS.md");
    let before = std::fs::read_to_string(&readme).unwrap();
    std::fs::write(&readme, format!("{before}\n人正在改\n")).unwrap();
    assert!(flow::confirm_split(&mut f.app, &f.project, "001", None).await.is_err());
    assert_eq!(flow::list(f.app.root(), &f.project).unwrap().len(), 1, "没建出半套需求");
    std::fs::write(&readme, before).unwrap();
    // 人在主目录里有没跟踪的文件（IDE 配置）：不挡拆分，也不被提交
    std::fs::create_dir_all(f.project.path.join(".idea")).unwrap();
    std::fs::write(f.project.path.join(".idea/workspace.xml"), "<x/>").unwrap();
    let made = flow::confirm_split(&mut f.app, &f.project, "001", None).await.unwrap();
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]), "?? .idea/", "没跟踪的文件原样留着");
    assert_eq!(made.iter().map(|s| (s.id.as_str(), s.level.as_str(), s.status.as_str())).collect::<Vec<_>>(), [("002", "L", "设计"), ("003", "L", "设计")]);
    let list = flow::list(f.app.root(), &f.project).unwrap();
    assert_eq!(list[0].status, "已拆分");
    assert!(flow::confirm_split(&mut f.app, &f.project, "001", None).await.is_err(), "不能拆两次");
    assert_eq!(flow::list(f.app.root(), &f.project).unwrap().len(), 3);
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]), "?? .idea/", "只留着人自己的文件");
}

#[tokio::test]
async fn declining_the_split_writes_one_design() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "退款和开票").await.unwrap();
    f.fake(SUGGEST, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();

    flow::decline_split(&mut f.app, &f.project, "001").await.unwrap();
    assert_eq!(f.view().summary.status, "设计");
    f.fake(ARCHITECT, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "用例", "{}", f.view().error);
    assert!(f.messages().contains("按一个需求写"));
}

#[tokio::test]
async fn a_requirement_has_exactly_one_design_and_lists_only_its_own_documents() {
    let mut f = fixture();
    // 主分支上已经有别的现行设计和别的需求的用例
    for (path, text) in [
        ("docs/技术设计/订单.md", "# 订单\n"),
        ("docs/用例/订单.md", "# 订单\n\n## C-订单-001 可下单\n类型：集成　验证：人工　需求：009\n\n应当允许。\n"),
    ] {
        let full = f.project.path.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    }
    git(&f.project.path, &["add", "-A"]);
    git(&f.project.path, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "已有内容", "--no-verify"]);
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    assert!(f.view().designs.is_empty() && f.view().case_items.is_empty(), "刚建的需求名下什么都没有");

    f.fake("mkdir -p docs/设计; echo '# 退款' > docs/设计/001-退款.md; echo '# 另一份' > docs/设计/001-另一份.md", "true", TESTER, SPLIT);
    assert!(flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.is_err());
    assert!(f.view().error.contains("只有一个设计"), "{}", f.view().error);
    f.fake("rm docs/设计/001-另一份.md; echo '改了' >> docs/技术设计/订单.md", "true", TESTER, SPLIT);
    assert!(flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.is_err());
    assert!(f.view().error.contains("不改现行设计"), "{}", f.view().error);

    f.fake("printf '# 订单\\n' > docs/技术设计/订单.md", "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "用例", "{}", f.view().error);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "拆任务", "{}", view.error);
    assert_eq!(view.designs.iter().map(|d| d.path.as_str()).collect::<Vec<_>>(), ["docs/设计/001-退款.md"]);
    assert_eq!(view.case_items.iter().map(|c| (c.id.as_str(), c.verify.as_str(), c.path.as_str())).collect::<Vec<_>>(), [("C-退款-001", "自动", "docs/用例/退款.md")]);
    assert_eq!(view.cases.len(), 1);
}

#[tokio::test]
async fn the_split_can_be_edited_before_confirming() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款和开票", "L", "退款，还要开票").await.unwrap();
    f.fake(SUGGEST, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "待确认拆分", "{}", f.view().error);
    let item = |name: &str, goal: &str| flow::Proposal { name: name.into(), goal: goal.into(), existing: String::new() };

    // 不合格的改法都拒绝，而且什么都没建
    let rejected = [
        vec![item("退款", "能退款")],
        vec![item("退款", "能退款"), item("开票", "  ")],
        vec![item("退款", "能退款"), item("//", "能开票")],
        Vec::new(),
    ];
    for items in rejected {
        assert!(flow::confirm_split(&mut f.app, &f.project, "001", Some(items.clone())).await.is_err(), "{items:?}");
    }
    assert_eq!(flow::list(f.app.root(), &f.project).unwrap().len(), 1);
    assert_eq!(f.view().summary.status, "待确认拆分");

    // 改名称、改目标、名称里不能进文件名的字符去掉
    let made = flow::confirm_split(&mut f.app, &f.project, "001", Some(vec![item("退款流程", "只做整单退款"), item("发票/开具", "只做电子发票")])).await.unwrap();
    assert_eq!(made.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["退款流程", "发票开具"]);
    let goal = std::fs::read_to_string(f.project.path.join(format!("docs/需求/{}-退款流程.md", made[0].id))).unwrap();
    assert!(goal.contains("只做整单退款") && !goal.contains("能退款"), "{goal}");
    assert_eq!(flow::list(f.app.root(), &f.project).unwrap()[0].status, "已拆分");
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]), "");
}

#[tokio::test]
async fn a_scaffold_requirement_goes_straight_to_approval_with_only_the_architect() {
    let mut f = fixture();
    // 没有总体设计不能建
    assert!(flow::create_scaffold(&f.project).await.unwrap_err().to_string().contains("还没有总体设计"));
    std::fs::create_dir_all(f.project.path.join("docs/技术设计")).unwrap();
    std::fs::write(f.project.path.join("docs/技术设计/总体设计.md"), "# 总体设计\n\n## 目标与约束\n\n给谁用。\n\n## 技术栈\n\n| 项目 | 选型 | 版本 | 原因 |\n|---|---|---|---|\n| 语言 | Python | 3.12 | 够用 |\n| 集成测试 | 起真实的命令行进程，喂真实的输入 | — | 像用户一样用 |\n\n## 总体架构\n\n单进程。\n\n| 部分 | 类型 | 技术 | 负责 | 依赖 |\n|---|---|---|---|---|\n| cli | 进程 | Python | 全部 | — |\n\n## 外部依赖\n\n无\n").unwrap();
    git(&f.project.path, &["add", "-A"]);
    git(&f.project.path, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "总体设计", "--no-verify"]);

    let made = flow::create_scaffold(&f.project).await.unwrap();
    assert_eq!((made.name.as_str(), made.level.as_str()), ("项目骨架", "架构"));
    assert!(flow::create_scaffold(&f.project).await.unwrap_err().to_string().contains("已经有骨架需求"), "只建一个");

    f.fake("mkdir -p docs/设计; echo '# 设计' > docs/设计/001-项目骨架.md", "true", TESTER, SPLIT);
    let seen = Roles::default();
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "拆任务", "{}", view.error);
    // 需求和设计都是架构师的：没有测试写用例，也没有三方核对；也不会建议拆分
    assert_eq!(*seen.0.lock().unwrap(), ["架构师"]);
    assert!(view.review.is_empty() && view.cases.is_empty());
    assert!(view.requirement.content.contains("改动设计：[001-项目骨架](../设计/001-项目骨架.md)"), "{}", view.requirement.content);

    // 点继续后任务也由架构师拆
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "待实施", "{}", f.view().error);
    assert_eq!(*seen.0.lock().unwrap(), ["架构师", "架构师"]);
}

/// 架构师认为要先改架构：什么都不写，回复以“需要改架构：”开头。
const NEED_ARCH: &str = r#"printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"需要改架构：要引入 Redis 做会话缓存，总体设计的技术栈里没有","usage":{}}'; exit 0"#;

#[tokio::test]
async fn a_requirement_that_needs_an_architecture_change_waits_and_resumes_after_the_architecture_session() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "退款，并用 Redis 缓存会话").await.unwrap();
    f.fake(NEED_ARCH, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "待确认架构", "{}", view.error);
    assert_eq!(view.arch_reason, "要引入 Redis 做会话缓存，总体设计的技术栈里没有");
    assert_eq!(view.arch_by, "架构师");
    assert!(!view.arch_updated && view.designs.is_empty(), "什么都没写");
    assert_eq!(*seen.0.lock().unwrap(), ["架构师"], "没有往下走");
    assert!(view.assessment.is_none(), "架构师自己提的，他的回复就是评估，不再调一次");

    // 在架构会话里改完并合进主分支（这里用一条提交和一个事件代替）
    std::fs::create_dir_all(f.project.path.join("docs/技术设计")).unwrap();
    std::fs::write(f.project.path.join("docs/技术设计/总体设计.md"), "# 总体设计\n加了 Redis\n").unwrap();
    git(&f.project.path, &["add", "-A"]);
    git(&f.project.path, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--no-verify", "-m", "架构修改：加 Redis"]);
    f.app.append_event("arch_merged", Some(&f.project.id), serde_json::json!({"files": ["docs/技术设计/总体设计.md"]})).unwrap();
    assert!(f.view().arch_updated, "提出之后架构会话合并过改动");

    // 继续：主分支并进需求分支，回到设计，这次架构师按最新的写
    flow::resume_after_arch(&mut f.app, &f.project, "001").await.unwrap();
    assert_eq!(f.view().summary.status, "设计");
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, "001");
    assert!(std::fs::read_to_string(worktree.join("docs/技术设计/总体设计.md")).unwrap().contains("Redis"), "需求分支上能看到新的总体设计");
    f.fake(ARCHITECT, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "用例", "{}", f.view().error);
    // 状态不对时不能操作
    assert!(flow::resume_after_arch(&mut f.app, &f.project, "001").await.is_err());
    assert!(flow::decline_arch(&mut f.app, &f.project, "001").await.is_err());
}

#[tokio::test]
async fn declining_the_architecture_change_writes_the_design_against_the_current_architecture() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "退款，并用 Redis 缓存会话").await.unwrap();
    f.fake(NEED_ARCH, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "待确认架构");

    flow::decline_arch(&mut f.app, &f.project, "001").await.unwrap();
    assert_eq!(f.view().summary.status, "设计");
    f.fake(ARCHITECT, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "用例", "{}", f.view().error);
    assert!(f.messages().contains("不改架构"), "要告诉架构师不要再提");
}

#[tokio::test]
async fn a_scaffold_requirement_is_never_sent_to_the_architecture_session() {
    // 骨架需求本来就是在总体设计的基础上做的，提示里没有“需要改架构”这一条
    let mut f = fixture();
    std::fs::create_dir_all(f.project.path.join("docs/技术设计")).unwrap();
    std::fs::write(f.project.path.join("docs/技术设计/总体设计.md"), "# 总体设计\n\n## 目标与约束\n\n给谁用。\n\n## 技术栈\n\n| 项目 | 选型 | 版本 | 原因 |\n|---|---|---|---|\n| 语言 | Python | 3.12 | 够用 |\n| 集成测试 | 起真实的命令行进程，喂真实的输入 | — | 像用户一样用 |\n\n## 总体架构\n\n单进程。\n\n| 部分 | 类型 | 技术 | 负责 | 依赖 |\n|---|---|---|---|---|\n| cli | 进程 | Python | 全部 | — |\n\n## 外部依赖\n\n无\n").unwrap();
    git(&f.project.path, &["add", "-A"]);
    git(&f.project.path, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--no-verify", "-m", "总体设计"]);
    flow::create_scaffold(&f.project).await.unwrap();
    f.fake("mkdir -p docs/设计; echo '# 设计' > docs/设计/001-项目骨架.md", "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &Roles::default()).await.unwrap();
    assert!(!f.messages().contains("需要改架构"));
}

/// 架构师回复“缺前置需求”后直接结束。
const PREREQ: &str = r#"printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"缺前置需求：退款要用支付平台\n- 支付平台：能下单和支付\n- 对账(单)：每天对一次账","usage":{}}'; exit 0"#;

fn commit_all(dir: &Path, message: &str) {
    git(dir, &["add", "-A"]);
    git(dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", message, "--no-verify"]);
}

#[tokio::test]
async fn a_missing_prerequisite_is_built_first_and_the_requirement_waits() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "7 天内可以退款").await.unwrap();
    assert!(flow::confirm_prereq(&mut f.app, &f.project, "001", None).await.is_err(), "没建议过不能补");

    f.fake(PREREQ, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "待确认前置", "{}", view.error);
    assert_eq!(view.proposals.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["支付平台", "对账单"], "名称里不能进文件名的字符去掉");
    assert!(view.designs.is_empty(), "缺前置时不写设计");
    assert!(view.waiting_on.is_empty(), "还没建出前置，没有依赖");

    let made = flow::confirm_prereq(&mut f.app, &f.project, "001", None).await.unwrap();
    assert_eq!(made.iter().map(|s| (s.id.as_str(), s.level.as_str(), s.status.as_str())).collect::<Vec<_>>(), [("002", "M", "设计"), ("003", "M", "设计")]);
    let view = f.view();
    assert_eq!(view.summary.status, "等前置");
    assert_eq!(view.waiting_on, ["002", "003"]);
    assert!(view.requirement.content.contains("依赖需求：002、003"), "{}", view.requirement.content);
    assert!(flow::confirm_prereq(&mut f.app, &f.project, "001", None).await.is_err(), "不能补两次");
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]), "");

    // 前置没完成：点继续不会往下走，也不会调用任何角色
    let before = f.messages();
    assert!(flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.is_err());
    assert!(f.view().error.contains("要等前置需求 002、003"), "{}", f.view().error);
    assert_eq!(f.view().summary.status, "等前置");
    assert_eq!(f.messages(), before);
}

#[tokio::test]
async fn when_the_prerequisites_are_done_the_design_is_checked_against_what_they_delivered() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "7 天内可以退款").await.unwrap();
    f.fake(PREREQ, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    flow::confirm_prereq(&mut f.app, &f.project, "001", Some(vec![Proposal { name: "支付平台".into(), goal: "能下单和支付".into(), existing: String::new() }])).await.unwrap();
    assert_eq!(f.view().waiting_on, ["002"], "改过后只留一项");

    // 前置在主分支上完成
    Repo::open(&f.project.path).unwrap().set_requirement_status("002", "完成").unwrap();
    commit_all(&f.project.path, "合并需求 002：完成");
    assert!(f.view().waiting_on.is_empty());

    // 点继续：回到设计，还没调用角色
    let before = f.messages();
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "设计", "{}", f.view().error);
    assert_eq!(f.messages(), before);

    // 再点继续：架构师写设计，提示里要求对照前置的实际交付核对假设
    f.fake(ARCHITECT, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "用例", "{}", f.view().error);
    assert!(f.messages().contains("依赖的需求 002 已经完成并合进主分支"), "{}", f.messages());
}

#[tokio::test]
async fn declining_the_prerequisite_writes_the_design_and_prerequisites_need_at_least_one() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "7 天内可以退款").await.unwrap();
    f.fake(PREREQ, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "待确认前置");
    assert!(flow::confirm_prereq(&mut f.app, &f.project, "001", Some(vec![])).await.is_err(), "一个都不留不行");
    assert!(flow::confirm_prereq(&mut f.app, &f.project, "001", Some(vec![Proposal { name: " ".into(), goal: "x".into(), existing: String::new() }])).await.is_err(), "名称为空不行");
    assert_eq!(f.view().summary.status, "待确认前置");

    flow::decline_prereq(&mut f.app, &f.project, "001").await.unwrap();
    assert_eq!(f.view().summary.status, "设计");
    assert!(flow::decline_prereq(&mut f.app, &f.project, "001").await.is_err(), "状态不对不能操作");
    f.fake(ARCHITECT, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "用例", "{}", f.view().error);
    assert!(f.messages().contains("不补前置"));
    assert_eq!(flow::list(f.app.root(), &f.project).unwrap().len(), 1, "没有建出前置需求");
}

#[tokio::test]
async fn a_hand_written_dependency_also_blocks_until_it_is_done() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "平台", "M", "平台").await.unwrap();
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    Repo::open(&f.project.path).unwrap().set_requirement_depends("002", &["001".to_string()]).unwrap();
    commit_all(&f.project.path, "写依赖");
    f.fake(ARCHITECT, "true", TESTER, SPLIT);
    assert!(flow::advance(&mut f.app, &f.project, "002", &Deny, &seen).await.is_err());
    assert!(flow::view(&f.app, &f.project, "002").unwrap().error.contains("要等前置需求 001"));
    assert_eq!(flow::view(&f.app, &f.project, "002").unwrap().waiting_on, ["001"]);
    assert_eq!(f.messages(), "", "没调用角色");
}

#[tokio::test]
async fn a_task_list_missing_a_case_goes_back_to_the_architect_on_continue() {
    // 架构师第一次写的清单漏了用例：停下；点“继续”时架构师改清单，不是原地报同一个错
    let mut f = fixture();
    let seen = Roles::default();
    let bad = "mkdir -p docs/任务; printf '# 001 退款 任务\\n\\n- [ ] 001-1 实现\\n\\n## 进度\\n' > docs/任务/001-退款.md";
    f.fake(ARCHITECT, "true", TESTER, bad);
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    for _ in 0..2 {
        flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    }
    assert!(flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.is_err());
    assert!(f.view().error.contains("没有覆盖用例 C-退款-001"), "{}", f.view().error);
    assert_eq!(f.view().summary.status, "拆任务");

    f.fake(ARCHITECT, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "核对", "{}", f.view().error);
    assert!(f.messages().contains("没有覆盖用例 C-退款-001"), "要告诉架构师漏了哪条");
}

#[tokio::test]
async fn running_the_tests_records_each_case_result_by_its_number() {
    use crewforge_studio::implement;
    let mut f = fixture();
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    assert!(implement::run_cases(&mut f.app, &f.project, "001", &Roles::default()).await.is_err(), "没有用例不能运行");

    let cases = "# 退款\n\n## C-退款-001 可退款\n类型：单元　验证：自动　需求：001\n\n应当允许。\n\n## C-退款-002 超期不退\n类型：单元　验证：自动　需求：001\n\n应当拒绝。\n\n## C-退款-003 没写测试\n类型：单元　验证：自动　需求：001\n\n应当提示。\n\n## C-退款-004 人工看\n类型：单元　验证：人工　需求：001\n\n界面好看。\n";
    std::fs::create_dir_all(f.project.path.join("docs/用例")).unwrap();
    std::fs::write(f.project.path.join("docs/用例/退款.md"), cases).unwrap();
    assert!(implement::run_cases(&mut f.app, &f.project, "001", &Roles::default()).await.is_err(), "没接入测试命令不能运行");

    let gates = r#"{"gates":{"unit":{"status":"已接入","command":"printf 'test C_退款_001_可退款 ... ok\ntest C_退款_002_超期 ... FAILED\n'; exit 1"}}}"#;
    std::fs::write(f.project.path.join("quality-gates.json"), gates).unwrap();
    assert_eq!(f.view().case_run_at, 0);
    assert!(f.view().case_items.iter().all(|c| c.result.is_empty()), "没运行过没有结果");

    // 测试失败不算出错，失败就是结果
    implement::run_cases(&mut f.app, &f.project, "001", &Roles::default()).await.unwrap();
    let view = f.view();
    assert!(view.case_run_at > 0);
    let result = |id: &str| view.case_items.iter().find(|c| c.id == id).unwrap().result.clone();
    assert_eq!(result("C-退款-001"), "通过");
    assert_eq!(result("C-退款-002"), "失败");
    assert_eq!(result("C-退款-003"), "没有结果", "输出里没有的不能算通过");
    assert_eq!(result("C-退款-004"), "", "人工用例不运行，不显示结果");
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]).lines().filter(|l| !l.contains("docs/用例") && !l.contains("quality-gates")).count(), 0, "不改任何文件");
}

#[tokio::test]
async fn the_cases_view_lists_every_case_by_business_function_and_runs_all_tests_on_main() {
    use crewforge_studio::cases;
    let mut f = fixture();
    let empty = cases::view(&f.app, &f.project).unwrap();
    assert!(empty.groups.is_empty() && empty.unit_command.is_empty(), "没有用例，单元测试也还没接入");
    let path = f.project.path.join("quality-gates.json");
    let before = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, r#"{"gates":{"unit":{"status":"已接入","command":"scripts/unit"}}}"#).unwrap();
    let wired = cases::view(&f.app, &f.project).unwrap();
    assert!(wired.groups.is_empty() && wired.unit_command == "scripts/unit", "没有用例，但说得出单元测试已经接入");
    std::fs::write(&path, before).unwrap();
    assert!(cases::run(&mut f.app, &f.project, &cases::Scope::All, &Roles::default()).await.is_err(), "没有用例不能运行");
    let last = cases::view(&f.app, &f.project).unwrap().unit_last.unwrap();
    assert!(!last.ok && last.summary.contains("主分支上还没有要跑单元测试的用例"), "没跑成的原因显示在页面上：{last:?}");

    std::fs::create_dir_all(f.project.path.join("docs/用例")).unwrap();
    std::fs::create_dir_all(f.project.path.join("docs/bug")).unwrap();
    std::fs::write(f.project.path.join("docs/用例/退款.md"), "# 退款\n\n## C-退款-001 可退款\n类型：单元　验证：自动　需求：001\n\n应当允许。\n\n## C-退款-002 超期不退\n类型：集成　验证：自动　需求：001、002\n\n应当拒绝。\n").unwrap();
    std::fs::write(f.project.path.join("docs/用例/订单.md"), "# 订单\n\n## C-订单-001 下单\n类型：单元　验证：自动　需求：002\n\n能下单。\n\n## C-订单-002 人工看\n类型：单元　验证：人工　需求：002\n\n界面好看。\n").unwrap();
    std::fs::write(f.project.path.join("docs/bug/B001-超期仍可退款.md"), "# B001 超期仍可退款\n用例：C-退款-002\n状态：未修复\n").unwrap();

    let view = cases::view(&f.app, &f.project).unwrap();
    let names: Vec<_> = view.groups.iter().map(|g| (g.name.as_str(), g.items.len())).collect();
    assert_eq!(names, vec![("订单", 2), ("退款", 2)], "按业务功能分组，跨需求的用例都在");
    let refund = &view.groups[1];
    assert_eq!(refund.path, "docs/用例/退款.md");
    assert_eq!(refund.items[1].kind, "集成");
    assert_eq!(refund.items[1].requirements, vec!["001", "002"]);
    assert_eq!(refund.items[1].bugs.iter().map(|b| (b.id.as_str(), b.status.as_str())).collect::<Vec<_>>(), vec![("B001", "未修复")], "bug 挂在用例下");
    assert!(refund.items[0].bugs.is_empty());
    assert!(view.groups.iter().flat_map(|g| &g.items).all(|c| c.result.is_empty()), "没运行过没有结果");

    // 只跑单元测试（程序跑）；测试失败不算出错
    let gates = r#"{"gates":{"unit":{"status":"已接入","command":"printf 'test C_退款_001_可退款 ... ok\ntest C_订单_001 ... FAILED\n'; exit 1"}}}"#;
    std::fs::write(f.project.path.join("quality-gates.json"), gates).unwrap();
    cases::run(&mut f.app, &f.project, &cases::Scope::All, &Roles::default()).await.unwrap();
    let view = cases::view(&f.app, &f.project).unwrap();
    let last = view.unit_last.clone().unwrap();
    assert_eq!((last.ok, last.summary.as_str()), (false, "通过 1，失败 1"), "只数单元用例：集成用例由 AI 测");
    let result = |id: &str| view.groups.iter().flat_map(|g| &g.items).find(|c| c.id == id).unwrap().unit.result.clone();
    assert_eq!(result("C-退款-001"), "通过");
    assert_eq!(result("C-订单-001"), "失败");
    assert_eq!(result("C-退款-002"), "", "集成用例不由程序跑");
    assert_eq!(result("C-订单-002"), "", "人工用例不运行");
    let refund2 = view.groups.iter().flat_map(|g| &g.items).find(|c| c.id == "C-退款-002").unwrap();
    assert_eq!((refund2.result.as_str(), refund2.ai.result.as_str()), ("", ""), "集成用例的结论看 AI，AI 还没测");
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]).lines().filter(|l| !l.contains("docs/") && !l.contains("quality-gates")).count(), 0, "不改任何文件");

    // 每条用例记下跑过没有、什么时候
    let first = view.groups.iter().flat_map(|g| &g.items).find(|c| c.id == "C-退款-001").unwrap().unit.at;
    assert!(first > 0);
    assert_eq!(view.groups.iter().flat_map(|g| &g.items).find(|c| c.id == "C-订单-002").unwrap().unit.at, 0, "人工用例没跑过");
    assert_eq!(view.requirements.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["001", "002"], "可以按需求看");

    // 只跑一条：只记这一条，其他用例保留上次的结果和时间
    let gates = r#"{"gates":{"unit":{"status":"已接入","command":"printf 'test C_订单_001 ... ok\ntest C_退款_001_可退款 ... FAILED\n'; exit 1"}}}"#;
    std::fs::write(f.project.path.join("quality-gates.json"), gates).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    cases::run(&mut f.app, &f.project, &cases::Scope::Case("C-订单-001".into()), &Roles::default()).await.unwrap();
    let view = cases::view(&f.app, &f.project).unwrap();
    let item = |id: &str| view.groups.iter().flat_map(|g| &g.items).find(|c| c.id == id).unwrap().clone();
    assert_eq!(item("C-订单-001").unit.result, "通过", "这一条更新了");
    assert_eq!(view.unit_last.clone().unwrap().summary, "只跑了 C-订单-001：通过 1，失败 0", "概况写明只跑了哪个范围");
    assert!(item("C-订单-001").unit.at > first);
    assert_eq!((item("C-退款-001").unit.result.as_str(), item("C-退款-001").unit.at), ("通过", first), "别的用例不受这次影响");

    // 跑一个需求：只记“需求”里有它的用例
    let gates = r#"{"gates":{"unit":{"status":"已接入","command":"printf 'test C_订单_001 ... FAILED\ntest C_退款_001_可退款 ... FAILED\n'; exit 1"}}}"#;
    std::fs::write(f.project.path.join("quality-gates.json"), gates).unwrap();
    cases::run(&mut f.app, &f.project, &cases::Scope::Requirement("002".into()), &Roles::default()).await.unwrap();
    let view = cases::view(&f.app, &f.project).unwrap();
    let item = |id: &str| view.groups.iter().flat_map(|g| &g.items).find(|c| c.id == id).unwrap().clone();
    assert_eq!(item("C-订单-001").unit.result, "失败", "C-订单-001 属于需求 002，这次跑了");
    assert_eq!(item("C-退款-001").unit.result, "通过", "C-退款-001 只属于需求 001，没跑");
    assert!(cases::run(&mut f.app, &f.project, &cases::Scope::Case("C-订单-002".into()), &Roles::default()).await.is_err(), "人工用例不能跑");
    assert!(cases::run(&mut f.app, &f.project, &cases::Scope::Case("C-退款-002".into()), &Roles::default()).await.is_err(), "集成用例不由程序跑");

    // 用例格式写坏时整页照样打开，显示原因
    std::fs::write(f.project.path.join("docs/用例/重复.md"), "# 重复\n\n## C-订单-001 又一个\n类型：单元　验证：自动　需求：002\n\n重复。\n").unwrap();
    let view = cases::view(&f.app, &f.project).unwrap();
    assert!(view.groups.is_empty() && view.error.contains("重复"), "{}", view.error);
}

/// 架构师：评估提案时建议改设计，其他时候照常写设计。
const ASSESS_DESIGN: &str = r#"case "$line" in *评估这个提案*) printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"结论：改设计。方案：会话缓存改用现有的数据库表","usage":{}}'; exit 0 ;; *) mkdir -p docs/设计; echo '# 退款' > docs/设计/001-退款.md ;; esac"#;

#[tokio::test]
async fn the_tester_can_ask_for_an_architecture_change_and_declining_sends_the_reason_to_the_design() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    f.fake(ASSESS_DESIGN, "true", NEED_ARCH, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "用例");

    // 写用例时测试说要改架构：停在待确认架构，记下是测试提的；架构师接着评估
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "待确认架构", "{}", view.error);
    assert_eq!((view.arch_by.as_str(), view.arch_reason.as_str()), ("测试", "要引入 Redis 做会话缓存，总体设计的技术栈里没有"));
    assert!(view.cases.is_empty(), "什么都没写");
    assert!(f.messages().contains("需要改架构："), "写用例的提示里有这个出口");
    let assessment = view.assessment.expect("测试提的要评估");
    assert_eq!((assessment.verdict.as_str(), assessment.error.as_str()), ("改设计", ""));
    assert!(f.messages().contains("评估这个提案") && f.messages().contains("要引入 Redis"), "架构师拿到了测试的原因");

    // 不改：回到设计，架构师拿着测试的原因按现有架构改设计；之后照常写用例
    flow::decline_arch(&mut f.app, &f.project, "001").await.unwrap();
    assert_eq!(f.view().summary.status, "设计");
    f.fake(ARCHITECT, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "用例", "{}", f.view().error);
    assert!(f.messages().contains("测试写用例时提出要改架构：要引入 Redis"), "架构师知道测试为什么提");
    assert!(f.messages().contains("你之前对这个提案的评估") && f.messages().contains("现有的数据库表"), "改设计时带着评估的方案");
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "拆任务", "{}", f.view().error);
}

/// 拆任务时架构师说：前提不成立，要等已有的需求 002。名单后面的说明里也有“- 要点：说明”，不能当成需求。
const SPLIT_NEEDS_002: &str = r#"printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"缺前置需求：\n- 需求 002\n\n我没有改任何文件。\n\n**核对到的情况**\n- **规则已经就位**：用例已经改好\n- 两边会冲突：同样的函数各写一套","usage":{}}'; exit 0"#;

/// 走到“拆任务”：写设计、写用例。
async fn to_split(f: &mut Fixture, seen: &Roles) {
    for _ in 0..2 {
        flow::advance(&mut f.app, &f.project, "001", &Deny, seen).await.unwrap();
    }
    assert_eq!(f.view().summary.status, "拆任务", "{}", f.view().error);
}

#[tokio::test]
async fn splitting_sees_main_and_can_wait_for_an_existing_requirement() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    flow::create_requirement(&f.project, "支付", "M", "能下单和支付").await.unwrap();
    f.fake(ARCHITECT, "true", TESTER, SPLIT_NEEDS_002);
    to_split(&mut f, &seen).await;
    // 写完设计之后，别的需求合进了主分支
    std::fs::write(f.project.path.join("平台.md"), "# 平台\n").unwrap();
    commit_all(&f.project.path, "别的需求合进来");

    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, "001");
    assert!(worktree.join("平台.md").is_file(), "拆任务前并了主分支");
    assert!(f.messages().contains("其他未完成的需求") && f.messages().contains("需求 002 支付"), "拆任务时列出其他需求");
    let view = f.view();
    assert_eq!(view.summary.status, "待确认前置", "{}", view.error);
    assert_eq!(view.proposals.iter().map(|p| (p.name.as_str(), p.existing.as_str())).collect::<Vec<_>>(), [("支付", "002")]);

    // 确认：不新建，只依赖已有的 002；之前的批准作废，任务清单没写
    let made = flow::confirm_prereq(&mut f.app, &f.project, "001", None).await.unwrap();
    assert!(made.is_empty(), "已有的需求不新建");
    assert_eq!(flow::list(f.app.root(), &f.project).unwrap().len(), 2);
    let view = f.view();
    assert_eq!(view.summary.status, "等前置");
    assert_eq!(view.waiting_on, ["002"]);
    assert!(!view.requirement.content.contains("批准："), "前置做完要重走设计，批准作废");
    assert!(view.tasks.is_empty());
}

#[tokio::test]
async fn declining_a_prerequisite_raised_while_splitting_goes_back_to_splitting() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    flow::create_requirement(&f.project, "支付", "M", "能下单和支付").await.unwrap();
    f.fake(ARCHITECT, "true", TESTER, SPLIT_NEEDS_002);
    to_split(&mut f, &seen).await;
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "待确认前置");

    flow::decline_prereq(&mut f.app, &f.project, "001").await.unwrap();
    assert_eq!(f.view().summary.status, "拆任务", "不补就回到拆任务，不回设计");
    f.fake(ARCHITECT, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "核对", "{}", f.view().error);
    assert!(f.messages().contains("不要再提缺前置需求"));
}

/// 只有一个网页、随时算准备好的集成测试清单
const WEB_ONLY: &str = r#"{"environments": [{"name": "本地", "ready": [{"name": "在运行", "command": "true"}]}], "surfaces": [{"name": "网页", "kind": "web", "environment": "本地", "url": "http://localhost:8088/"}]}"#;

#[tokio::test]
async fn integration_testing_is_driven_by_the_ai_and_files_bugs_for_what_does_not_match() {
    use crewforge_studio::{ai_test, cases};
    let mut f = fixture();
    std::fs::create_dir_all(f.project.path.join("docs/用例")).unwrap();
    std::fs::write(f.project.path.join("docs/用例/退款.md"), "# 退款\n\n## C-退款-001 页面上退款\n类型：集成　验证：自动　需求：001\n\n点退款按钮后看到已退款。\n\n## C-退款-002 好看\n类型：集成　验证：人工　需求：001\n\n画面好看。\n").unwrap();
    std::fs::write(f.project.path.join("integration-tests.json"), WEB_ONLY).unwrap();
    commit_all(&f.project.path, "用例");
    let args = f.tmp.path().join("args");
    // 测试角色：记下启动参数，在工作区里乱改一通，再按格式回复
    let tester = format!(
        r#"printf '%s' "$*" > '{}'; touch 测试留下的.txt; echo 改了 >> docs/用例/退款.md; printf '%s\n' '{{"type":"result","subtype":"success","is_error":false,"result":"x","structured_output":{{"cases":[{{"id":"C-退款-001","checks":[{{"expect":"已退款","saw":"点了退款按钮没反应","result":"不符合"}}]}},{{"id":"C-退款-002","checks":[{{"expect":"好看","saw":"画面整齐","result":"符合"}}]}}],"unavailable":""}},"usage":{{}},"total_cost_usd":0.42}}'; exit 0"#,
        args.display()
    );
    f.fake(ARCHITECT, "true", &tester, SPLIT);
    // 上次留下的临时文件：这次开始前清掉
    let scratch = crewforge_studio::session::ai_test_scratch(f.app.root(), &f.project.id);
    std::fs::create_dir_all(scratch.join("node_modules")).unwrap();
    std::fs::write(scratch.join("上次的截图.png"), "x").unwrap();
    ai_test::run(&mut f.app, &f.project, &cases::Scope::All.into(), &Deny, &Roles::default()).await.unwrap();
    assert!(scratch.is_dir() && !scratch.join("上次的截图.png").exists() && !scratch.join("node_modules").exists(), "临时目录只留这一次的");

    let launched = std::fs::read_to_string(&args).unwrap();
    assert!(!launched.contains("--chrome") && !launched.contains("playwright"), "不用人自己的 Chrome：{launched}");
    assert!(!launched.contains("\"sandbox\""), "让 AI 测试不开沙箱");
    assert!(launched.contains("--permission-mode auto"), "让 AI 测试用 Claude Code 的 auto 模式：{launched}");
    let view = cases::view(&f.app, &f.project).unwrap();
    let item = |id: &str| view.groups[0].items.iter().find(|c| c.id == id).unwrap().ai.clone();
    assert_eq!((item("C-退款-001").result.as_str(), item("C-退款-001").note.as_str()), ("失败", "预期已退款，实际点了退款按钮没反应"));
    assert_eq!(item("C-退款-002").result, "通过", "人工验证的用例也能交给 AI 看");
    let last = view.ai_last.unwrap();
    assert_eq!((last.summary.as_str(), last.ok, last.cost_usd), ("通过 1，失败 1，判断不了 0", false, Some(0.42)));
    // 测试里的改动都撤掉了，人的主目录也没被碰
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, "aitest");
    assert_eq!(git(&worktree, &["status", "--porcelain"]), "", "AI 测试不改项目");
    assert!(!f.project.path.join("测试留下的.txt").exists());
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]), "");

    // 失败的提 bug（主分支上，已提交），挂在用例下；通过的不提
    let bugs = crewforge_studio::bugs::view(&f.project).unwrap();
    assert_eq!(bugs.iter().map(|b| (b.case.as_str(), b.status.as_str())).collect::<Vec<_>>(), [("C-退款-001", "未修复")], "{bugs:?}");
    assert!(bugs[0].path.starts_with("docs/bug/B001-") && bugs[0].body.contains("点了退款按钮没反应"), "{:?}", bugs[0]);
    assert!(git(&f.project.path, &["log", "-1", "--format=%s"]).contains("C-退款-001"));
    assert_eq!(view.groups[0].items[0].bugs.len(), 1, "用例页上看得到");

    // 再测还失败：不重复提，补一条记录
    f.fake(ARCHITECT, "true", &tester, SPLIT);
    ai_test::run(&mut f.app, &f.project, &cases::Scope::Case("C-退款-001".into()).into(), &Deny, &Roles::default()).await.unwrap();
    let bugs = crewforge_studio::bugs::view(&f.project).unwrap();
    assert_eq!(bugs.len(), 1);
    assert!(bugs[0].body.contains("仍然失败"), "{}", bugs[0].body);

    // 修好了（待验证），再测通过：关闭
    crewforge_store::repo::Repo::open(&f.project.path).unwrap().set_bug_status("B001", "待验证").unwrap();
    commit_all(&f.project.path, "修好了");
    let passing = r#"printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"x","structured_output":{"cases":[{"id":"C-退款-001","checks":[{"expect":"已退款","saw":"点了退款显示已退款","result":"符合"}]}],"unavailable":""},"usage":{}}'; exit 0"#;
    f.fake(ARCHITECT, "true", passing, SPLIT);
    ai_test::run(&mut f.app, &f.project, &cases::Scope::Case("C-退款-001".into()).into(), &Deny, &Roles::default()).await.unwrap();
    assert_eq!(crewforge_studio::bugs::view(&f.project).unwrap()[0].status, "已关闭");
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]), "");

    // 回复没按格式写：记下没测成的原因
    let bad = r#"printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"都挺好","usage":{}}'; exit 0"#;
    f.fake(ARCHITECT, "true", bad, SPLIT);
    assert!(ai_test::run(&mut f.app, &f.project, &cases::Scope::Case("C-退款-001".into()).into(), &Deny, &Roles::default()).await.is_err());
    let last = cases::view(&f.app, &f.project).unwrap().ai_last.unwrap();
    assert!(last.summary.starts_with("没测成") && !last.ok, "{last:?}");
}

#[tokio::test]
async fn a_wrongly_created_requirement_can_be_withdrawn() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "7 天内可以退款").await.unwrap();
    f.fake(PREREQ, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    flow::confirm_prereq(&mut f.app, &f.project, "001", None).await.unwrap();
    assert_eq!(f.view().waiting_on, ["002", "003"]);
    // 建错的需求目标里引用了只在别的分支上才有的用例
    let main = Repo::open(&f.project.path).unwrap();
    let path = main.requirement("002").unwrap().path;
    std::fs::write(&path, std::fs::read_to_string(&path).unwrap().replace("能下单和支付", "补 C-退款-029 的测试")).unwrap();
    commit_all(&f.project.path, "改目标");

    // 002 停下过：撤掉后不再显示之前停下的原因
    f.app.append_event("flow_failed", Some(&f.project.id), serde_json::json!({"requirement": "002", "error": "文档之间的引用或格式有问题"})).unwrap();
    assert!(!flow::view(&f.app, &f.project, "002").unwrap().error.is_empty());
    let updated = flow::withdraw(&mut f.app, &f.project, "002", "架构师的理由被建成了需求，C-退款-028 由 001 写").await.unwrap();
    assert_eq!(flow::view(&f.app, &f.project, "002").unwrap().error, "", "撤掉的需求不显示旧的停下原因");
    assert_eq!(updated, ["001"], "依赖它的需求去掉这一项");
    assert_eq!(f.view().waiting_on, ["003"]);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("状态：已撤掉") && text.contains("架构师的理由被建成了需求") && text.contains("git show"), "{text}");
    assert!(!text.contains("C-退款-029"), "正文去掉，不再挡住文档检查");
    assert!(text.contains("退款-028 由 001 写") && !text.contains("C-退款-028"), "原因里的用例编号去掉“C-”：占位留在主分支上，不能再挡住检查");
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]), "");
    let all = flow::list(f.app.root(), &f.project).unwrap();
    assert_eq!(all.iter().find(|s| s.id == "002").unwrap().status, "已撤掉");
    assert!(flow::withdraw(&mut f.app, &f.project, "002", "").await.is_err(), "不能撤两次");
    let before = f.messages();
    assert!(flow::advance(&mut f.app, &f.project, "002", &Deny, &seen).await.is_err(), "撤掉的不能再继续");
    assert_eq!(f.messages(), before, "也不调用角色");

    // 有工作区的需求：工作区删掉，分支保留；编号不再分配
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, "001");
    assert!(worktree.exists());
    let service = running::start(f.app.root(), &f.project.path, "001", 41930).await;
    assert!(flow::withdraw(&mut f.app, &f.project, "001", "").await.unwrap().is_empty());
    assert!(!worktree.exists(), "工作区删掉");
    service.assert_stopped();
    assert!(!git(&f.project.path, &["branch", "--list", "req/001"]).is_empty(), "分支保留");
    assert_eq!(flow::list(f.app.root(), &f.project).unwrap().iter().find(|s| s.id == "001").unwrap().status, "已撤掉");
    assert!(flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.is_err());
    assert!(!worktree.exists(), "不会从留着的分支重建工作区");
    let next = flow::create_requirement(&f.project, "开票", "M", "可以开票").await.unwrap();
    assert_eq!(next.id, "004", "撤掉的编号不再分配");
}

/// 整理需求时架构师的判断：001 保留，002 撤掉，003 要人定。
const TIDY: &str = r#"printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"- 001 保留：要做退款\n- 002 撤掉：是 001 回复里的理由\n- 003 要你定：和 001 的做法不同，推荐留 001\n\n说明：002 是建错的","usage":{}}'; exit 0"#;

#[tokio::test]
async fn the_architect_suggests_which_requirements_to_withdraw_and_people_confirm() {
    let mut f = fixture();
    let seen = Roles::default();
    for (name, goal) in [("退款", "7 天内可以退款"), ("规则已经就位", "本分支已有新写法的用例"), ("另一种退款", "按钮退款")] {
        flow::create_requirement(&f.project, name, "M", goal).await.unwrap();
    }
    assert_eq!(tidy::latest(&f.app, &f.project).unwrap(), tidy::Review::default(), "还没整理过");
    // 架构师改了文件：这次判断作废，记下原因，文件不留
    f.fake(&format!("touch 乱写的.md; {TIDY}"), "true", TESTER, SPLIT);
    tidy::run(&mut f.app, &f.project, &Deny, &seen).await.unwrap();
    let review = tidy::latest(&f.app, &f.project).unwrap();
    assert!(review.error.contains("整理只看不改") && review.items.is_empty(), "{review:?}");
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, "review");
    assert!(!worktree.join("乱写的.md").exists(), "只读工作区重置回主分支");

    f.fake(TIDY, "true", TESTER, SPLIT);
    tidy::run(&mut f.app, &f.project, &Deny, &seen).await.unwrap();
    assert!(f.messages().contains("规则已经就位") && f.messages().contains("本分支已有新写法的用例"), "把每个需求的名称和目标给架构师");

    let review = tidy::latest(&f.app, &f.project).unwrap();
    assert!(review.error.is_empty(), "{}", review.error);
    let got: Vec<(&str, &str)> = review.items.iter().map(|i| (i.id.as_str(), i.verdict.as_str())).collect();
    assert_eq!(got, [("001", "保留"), ("002", "撤掉"), ("003", "要你定")]);
    assert_eq!(review.items[1].name, "规则已经就位");
    assert_eq!(flow::list(f.app.root(), &f.project).unwrap().iter().filter(|s| s.status == "已撤掉").count(), 0, "架构师只给建议，不会自己撤");

    // 人勾选后撤掉：原因写架构师的理由；撤掉的不再出现在建议里
    assert_eq!(tidy::apply(&mut f.app, &f.project, &["002".to_string()]).await.unwrap(), ["002"]);
    let main = Repo::open(&f.project.path).unwrap();
    let text = std::fs::read_to_string(main.requirement("002").unwrap().path).unwrap();
    assert!(text.contains("状态：已撤掉") && text.contains("整理需求：是 001 回复里的理由"), "{text}");
    let left: Vec<String> = tidy::latest(&f.app, &f.project).unwrap().items.into_iter().map(|i| i.id).collect();
    assert_eq!(left, ["001", "003"]);
    // 要你定的 003，人决定保留：不再问，改成保留
    tidy::keep(&mut f.app, &f.project, "003").unwrap();
    let kept = tidy::latest(&f.app, &f.project).unwrap().items.into_iter().find(|i| i.id == "003").unwrap();
    assert_eq!(kept.verdict, "保留");
    assert!(kept.reason.starts_with("你决定保留"), "{}", kept.reason);
    assert!(tidy::apply(&mut f.app, &f.project, &["002".to_string()]).await.unwrap_err().to_string().contains("架构师没有建议撤掉需求 002"), "撤掉了就不在建议里");
    assert!(tidy::apply(&mut f.app, &f.project, &["001".to_string()]).await.unwrap_err().to_string().contains("架构师没有建议撤掉需求 001"), "建议保留的不能撤");
    assert_eq!(flow::list(f.app.root(), &f.project).unwrap().iter().find(|s| s.id == "001").unwrap().status, "设计");
}


#[tokio::test]
async fn requirements_on_main_do_not_cite_cases_that_main_does_not_have() {
    let mut f = fixture();
    let seen = Roles::default();
    // 建需求时拦住：名称或目标里引用了主分支上没有的用例
    let err = flow::create_requirement(&f.project, "核对（C-退款-029）", "M", "补测试").await.unwrap_err().to_string();
    assert!(err.contains("主分支上还没有的用例 C-退款-029"), "{err}");
    assert!(flow::list(f.app.root(), &f.project).unwrap().is_empty(), "一个都没建");

    // 补前置时，任何一项引用了没有的用例，就一个都不建
    flow::create_requirement(&f.project, "退款", "M", "7 天内可以退款").await.unwrap();
    f.fake(PREREQ, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    let edited = vec![
        Proposal { name: "支付平台".into(), goal: "能下单和支付".into(), existing: String::new() },
        Proposal { name: "对账".into(), goal: "补 C-退款-029 的测试".into(), existing: String::new() },
    ];
    assert!(flow::confirm_prereq(&mut f.app, &f.project, "001", Some(edited)).await.unwrap_err().to_string().contains("C-退款-029"));
    assert_eq!(flow::list(f.app.root(), &f.project).unwrap().len(), 1);

    // 已经写进主分支的（比如旧版建的）：停下的原因里认出是哪个需求挡住，系统改掉编号
    let main = Repo::open(&f.project.path).unwrap();
    let path = main.create_requirement(&crewforge_store::repo::NewRequirement { name: "核对".into(), level: "M".into(), goal: "补 C-退款-029 的测试".into(), ..Default::default() }).unwrap().path;
    commit_all(&f.project.path, "旧版建的需求");
    f.app.append_event("flow_failed", Some(&f.project.id), serde_json::json!({"requirement": "001", "error": "文档之间的引用或格式有问题，不能继续：\n✗ docs/需求/002-核对.md:9 引用的用例不存在：C-退款-029"})).unwrap();
    let view = f.view();
    assert_eq!(view.blocked_by.len(), 1);
    assert_eq!((view.blocked_by[0].id.as_str(), view.blocked_by[0].cases.clone()), ("002", vec!["C-退款-029".to_string()]));
    assert_eq!(flow::fix_case_refs(&mut f.app, &f.project, "001", &["002".to_string()]).await.unwrap(), ["002"]);
    assert_eq!(f.view().error, "", "改掉之后停下的原因算处理了，卡片和旧报错都不再显示");
    assert!(f.view().blocked_by.is_empty());
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("补 退款-029 的测试") && !text.contains("C-退款-029"), "{text}");
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]), "", "改完提交了");
    assert!(flow::fix_case_refs(&mut f.app, &f.project, "001", &["002".to_string()]).await.unwrap().is_empty(), "没得改就不提交");
}

/// 核对有问题时架构师的汇总：结论第一行，之后“意见：”“理由：”。只在汇总的提示里回这一段。
const ROUTE: &str = r#"case "$line" in *汇总*) printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"结论：交给测试\n\n意见：把 tests/test_refund.py 里 C-退款-001 的期望值改成 2。\n\n理由：开发说得对，测试的期望值写反了。","usage":{}}' ;; *) mkdir -p docs/设计; echo '# 退款' > docs/设计/001-退款.md ;; esac"#;

#[tokio::test]
async fn check_problems_are_summed_up_by_the_architect_into_one_recommendation() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    f.fake(ROUTE, PROBLEM, TESTER, SPLIT);
    for _ in 0..4 {
        flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    }
    let view = f.view();
    assert_eq!(view.summary.status, "核对有问题", "{}", view.error);
    let route = view.check_route.expect("核对有问题后架构师汇总了");
    assert_eq!(route.verdict, "交给测试");
    assert_eq!(route.comment, "把 tests/test_refund.py 里 C-退款-001 的期望值改成 2。");
    assert_eq!(route.reason, "开发说得对，测试的期望值写反了。");
    assert!(route.error.is_empty());
    let messages = f.messages();
    assert!(messages.contains("测试的期望值写反了，建议测试改"), "汇总时把各方意见给架构师");
    // 写设计、拆任务、核对、汇总时都告诉角色集成测试的分工，免得在停止条件和任务里要求集成用例写自动测试
    assert!(messages.matches("集成测试的分工").count() >= 4, "{}", messages.matches("集成测试的分工").count());

    // 人照推荐交给测试改：回到核对，之前的汇总不再显示
    f.fake(ROUTE, "true", "printf '# C-退款-001 改过\n' > tests/test_refund.py", SPLIT);
    flow::revise(&mut f.app, &f.project, "001", Role::Tester, &route.comment, &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "核对");
    assert!(f.view().check_route.is_none());
    assert!(f.messages().lines().last().unwrap_or("").contains("集成测试的分工"), "改的时候也知道集成测试的分工");
}

/// 门禁建议：架构师的名单。
const GATES_ADVICE: &str = r#"printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"- guard 接入：scripts/check 里已经调用 guard.py\n- e2e 不适用：集成测试由 AI 测试员按用例实测\n- ci 保持待定：没有远程仓库\n- arch 保持待定：还没有能机检的约束","usage":{}}'; exit 0"#;

#[tokio::test]
async fn the_architect_suggests_what_to_do_with_gates_that_are_not_wired() {
    let mut f = fixture();
    let seen = Roles::default();
    assert_eq!(crewforge_studio::gates::latest(&f.app, &f.project).unwrap(), crewforge_studio::gates::Review::default(), "还没判断过");
    f.fake(GATES_ADVICE, "true", TESTER, SPLIT);
    crewforge_studio::gates::run(&mut f.app, &f.project, &Deny, &seen).await.unwrap();
    assert!(f.messages().contains("没有远程仓库") && f.messages().contains("guard（规则守卫）"), "告诉架构师有没有远程仓库、哪些门禁没接入");
    let review = crewforge_studio::gates::latest(&f.app, &f.project).unwrap();
    assert!(review.error.is_empty() && !review.stale, "{review:?}");
    let got: Vec<(&str, &str)> = review.items.iter().map(|i| (i.gate.as_str(), i.verdict.as_str())).collect();
    assert_eq!(got, [("guard", "接入"), ("e2e", "不适用"), ("ci", "保持待定"), ("arch", "保持待定")]);

    // 交给开发的话：只带勾选的、要动手的（保持待定的不带）
    let text = crewforge_studio::gates::instruction_for(&review, &["guard".to_string(), "e2e".to_string(), "ci".to_string()]);
    assert!(text.contains("规则守卫（guard）：接入") && text.contains("端到端测试（e2e）：标为不适用，原因写：集成测试由 AI 测试员按用例实测"), "{text}");
    assert!(!text.contains("持续集成（ci）"), "保持待定的不交出去");

    // 门禁配置改过：建议标为过期；接入了的不再列
    let path = f.project.path.join("quality-gates.json");
    let mut config: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    config["gates"]["guard"]["status"] = serde_json::json!("已接入");
    std::fs::write(&path, serde_json::to_string_pretty(&config).unwrap()).unwrap();
    let review = crewforge_studio::gates::latest(&f.app, &f.project).unwrap();
    assert!(review.stale);
    assert!(!review.items.iter().any(|i| i.gate == "guard"));
}

/// 从 Crewforge 移除项目：Crewforge 建的工作区注销并删掉，分支和仓库都还在，登记删掉。
#[tokio::test]
async fn removing_a_project_cleans_up_crewforges_worktrees_but_keeps_the_repository() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "7 天内可以退款").await.unwrap();
    f.fake(ARCHITECT, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, "001");
    assert!(worktree.exists());

    let service = running::start(f.app.root(), &f.project.path, "001", 41931).await;
    crewforge_studio::manage::delete_project(&mut f.app, &f.project.id).await.unwrap();
    service.assert_cleared();
    assert!(!worktree.exists() && !worktree.parent().unwrap().exists(), "工作区删掉");
    assert!(!git(&f.project.path, &["worktree", "list"]).contains("001"), "从仓库里注销");
    assert!(!git(&f.project.path, &["branch", "--list", "req/001"]).is_empty(), "分支保留");
    assert!(f.project.path.join("docs/需求").is_dir(), "仓库不动");
    assert!(f.app.projects().unwrap().is_empty(), "登记删掉");
}

/// 需求结束后统一收尾（docs/决策记录/需求结束后统一收尾.md）：前置被拆分时，等它的需求改为等拆出来的需求，不会永远等下去；
/// 已拆分、已撤掉的需求不能再当前置。
#[tokio::test]
async fn when_a_prerequisite_is_divided_the_waiting_requirement_waits_for_its_parts() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "7 天内可以退款").await.unwrap();
    f.fake(PREREQ, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    flow::confirm_prereq(&mut f.app, &f.project, "001", None).await.unwrap();
    assert_eq!(f.view().waiting_on, ["002", "003"]);

    // 前置 002 被拆成两个
    f.fake(SUGGEST, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "002", &Deny, &seen).await.unwrap();
    assert_eq!(flow::view(&f.app, &f.project, "002").unwrap().summary.status, "待确认拆分");
    let made = flow::confirm_split(&mut f.app, &f.project, "002", None).await.unwrap();
    assert_eq!(made.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["004", "005"]);
    let view = f.view();
    assert_eq!(view.summary.status, "等前置");
    assert_eq!(view.waiting_on, ["004", "005", "003"], "002 换成拆出来的需求");
    assert!(view.requirement.content.contains("依赖需求：004、005、003"), "{}", view.requirement.content);

    // 已拆分的 002 不能再当别的需求的前置
    flow::create_requirement(&f.project, "开票", "M", "可以开票").await.unwrap();
    f.fake(PREREQ, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "006", &Deny, &seen).await.unwrap();
    assert_eq!(flow::view(&f.app, &f.project, "006").unwrap().summary.status, "待确认前置");
    let existing = vec![flow::Proposal { name: String::new(), goal: String::new(), existing: "002".into() }];
    let err = flow::confirm_prereq(&mut f.app, &f.project, "006", Some(existing)).await.unwrap_err().to_string();
    assert!(err.contains("已拆分") && err.contains("不能当前置"), "{err}");
    assert_eq!(flow::view(&f.app, &f.project, "006").unwrap().summary.status, "待确认前置", "没动");
}

/// 前置全部结束时，等它的需求自动回到设计：不用人再点一次，也不调用角色。
#[tokio::test]
async fn a_waiting_requirement_returns_to_design_by_itself_when_nothing_is_left_to_wait_for() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "7 天内可以退款").await.unwrap();
    f.fake(PREREQ, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    flow::confirm_prereq(&mut f.app, &f.project, "001", None).await.unwrap();
    assert!(flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.is_err(), "等的时候点继续，留下停下原因");
    let before = f.messages();

    // 还剩一个没完成：继续等
    flow::withdraw(&mut f.app, &f.project, "003", "不要了").await.unwrap();
    assert_eq!(f.view().summary.status, "等前置");

    // 002 在主分支上完成；剩下的都结束时自动回到设计
    flow::create_requirement(&f.project, "多余的", "M", "多余").await.unwrap();
    std::fs::write(f.project.path.join("platform.txt"), "支付平台\n").unwrap();
    Repo::open(&f.project.path).unwrap().set_requirement_status("002", "完成").unwrap();
    commit_all(&f.project.path, "合并需求 002：完成");

    // 等的需求工作区里有没提交的改动：不影响别的需求结束，它先留在原地
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, "001");
    std::fs::write(worktree.join("草稿.txt"), "x").unwrap();
    flow::withdraw(&mut f.app, &f.project, "004", "多余").await.unwrap();
    assert_eq!(f.view().summary.status, "等前置");
    std::fs::remove_file(worktree.join("草稿.txt")).unwrap();

    flow::create_requirement(&f.project, "也多余", "M", "多余").await.unwrap();
    flow::withdraw(&mut f.app, &f.project, "005", "多余").await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "设计");
    assert_eq!(view.error, "", "“要等前置需求”已经不成立");
    assert_eq!(f.messages(), before, "没调用角色");

    // 写设计前主分支已经并进来，架构师看得到前置做出的东西
    assert!(!worktree.join("platform.txt").exists());
    f.fake(ARCHITECT, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "用例", "{}", f.view().error);
    assert!(worktree.join("platform.txt").exists());
}

/// 建议的前置后来由别的需求建出来了（比如另一个需求拆分）：整理需求时架构师核对出来，卡片改成指向已有的，确认时不重复建。
#[tokio::test]
async fn suggested_prerequisites_that_exist_by_now_are_linked_instead_of_created_again() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "7 天内可以退款").await.unwrap();
    f.fake(PREREQ, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    let checked = |pairs: &str| format!(r#"printf '%s\n' '{{"type":"result","subtype":"success","is_error":false,"result":"- 001 保留：要做退款{pairs}","usage":{{}}}}'; exit 0"#);

    // 名称和建议里的不一样，也能由架构师认出来
    flow::create_requirement(&f.project, "在线支付平台", "M", "能下单和支付").await.unwrap();
    f.fake(&checked(r"\n- 001 前置 1 = 002"), "true", TESTER, SPLIT);
    tidy::run(&mut f.app, &f.project, &Deny, &seen).await.unwrap();
    assert!(f.messages().contains("2. 对账单：每天对一次账"), "把建议的前置给架构师核对");
    let existing = |view: &flow::View| view.proposals.iter().map(|p| (p.name.clone(), p.existing.clone())).collect::<Vec<_>>();
    assert_eq!(existing(&f.view()), [("在线支付平台".to_string(), "002".to_string()), ("对账单".to_string(), String::new())]);
    assert_eq!(f.view().summary.status, "待确认前置", "仍由人确认");

    // 已经指向的不再问；没认出来的保持原样
    f.fake(&checked(""), "true", TESTER, SPLIT);
    tidy::run(&mut f.app, &f.project, &Deny, &seen).await.unwrap();
    assert_eq!(existing(&f.view())[0].1, "002");

    let made = flow::confirm_prereq(&mut f.app, &f.project, "001", None).await.unwrap();
    assert_eq!(made.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["对账单"], "只建还没有的");
    assert_eq!(f.view().waiting_on, ["003", "002"]);
}

/// 指向的已有需求都完成了：确认后不用等，直接回到设计。
#[tokio::test]
async fn confirming_prerequisites_that_are_already_done_goes_straight_back_to_design() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "7 天内可以退款").await.unwrap();
    f.fake(PREREQ, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    flow::create_requirement(&f.project, "支付", "M", "能支付").await.unwrap();
    Repo::open(&f.project.path).unwrap().set_requirement_status("002", "完成").unwrap();
    commit_all(&f.project.path, "合并需求 002：完成");
    let items = vec![Proposal { name: "支付".into(), goal: "已有".into(), existing: "002".into() }];
    assert!(flow::confirm_prereq(&mut f.app, &f.project, "001", Some(items)).await.unwrap().is_empty());
    assert_eq!(f.view().summary.status, "设计");
}

/// 骨架需求撤掉后可以重新建：撤掉的占位留着“架构”级别，不能再挡住。
#[tokio::test]
async fn a_withdrawn_scaffold_requirement_can_be_created_again() {
    let mut f = fixture();
    std::fs::create_dir_all(f.project.path.join("docs/技术设计")).unwrap();
    std::fs::write(f.project.path.join("docs/技术设计/总体设计.md"), "# 总体设计\n").unwrap();
    commit_all(&f.project.path, "总体设计");
    flow::create_scaffold(&f.project).await.unwrap();
    assert!(flow::create_scaffold(&f.project).await.is_err(), "只建一个");
    flow::withdraw(&mut f.app, &f.project, "001", "建错了").await.unwrap();
    let again = flow::create_scaffold(&f.project).await.unwrap();
    assert_eq!((again.id.as_str(), again.level.as_str()), ("002", "架构"));
}

/// 用例页能停掉正在跑的 AI 测试：停止信号登记在 AI_TEST 下；停了不记结果、不提 bug，测试用的工作区还原。
#[tokio::test]
async fn a_running_ai_test_can_be_stopped() {
    use crewforge_studio::{ai_test, cases, session};
    let mut f = fixture();
    std::fs::create_dir_all(f.project.path.join("docs/用例")).unwrap();
    std::fs::write(f.project.path.join("docs/用例/退款.md"), "# 退款\n\n## C-退款-001 页面上退款\n类型：集成　验证：自动　需求：001\n\n点退款按钮后看到已退款。\n").unwrap();
    std::fs::write(f.project.path.join("integration-tests.json"), WEB_ONLY).unwrap();
    commit_all(&f.project.path, "用例");
    // 测试角色：在工作区里留下改动，然后一直不回复
    f.fake(ARCHITECT, "true", "touch 测试留下的.txt; sleep 30", SPLIT);
    let project_id = f.project.id.clone();
    let stopper = async {
        for _ in 0..200 {
            if session::stop(&project_id, session::AI_TEST) {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        false
    };
    let started = std::time::Instant::now();
    let seen = Roles::default();
    let ask = cases::Scope::All.into();
    let (result, stopped) = tokio::join!(ai_test::run(&mut f.app, &f.project, &ask, &Deny, &seen), stopper);
    assert!(stopped, "跑起来后能停");
    assert!(started.elapsed() < std::time::Duration::from_secs(20), "没等它跑完");
    let err = format!("{:#}", result.unwrap_err());
    assert!(err.contains(session::STOPPED), "{err}");
    let view = cases::view(&f.app, &f.project).unwrap();
    assert_eq!(view.groups[0].items[0].ai.result, "", "停了不记结论");
    assert!(crewforge_studio::bugs::view(&f.project).unwrap().is_empty(), "不提 bug");
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, "aitest");
    assert_eq!(git(&worktree, &["status", "--porcelain"]), "", "测试用的工作区还原");
}

/// 角色把依赖缓存留在工作区里（真实项目里遇到过 4.6 万个文件）：说清来自哪、一个都不提交；只清掉它，写好的用例留着，点继续就往下走。
#[tokio::test]
async fn bulk_caches_are_explained_and_cleared_while_the_work_is_kept() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    let store = "mkdir -p .pnpm-store/v3; i=0; while [ $i -lt 300 ]; do : > .pnpm-store/v3/$i; i=$((i+1)); done";
    f.fake(ARCHITECT, "true", &format!("{TESTER}; {store}"), SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert!(flow::clear_caches(&mut f.app, &f.project, "001", &[".pnpm-store".into()]).await.is_err(), "没有缓存时没有可清的");
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, "001");
    let head = git(&worktree, &["rev-parse", "HEAD"]);

    assert!(flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.is_err());
    let view = f.view();
    assert_eq!(view.summary.status, "用例");
    assert!(view.error.contains("`.pnpm-store` 多出 300 个文件") && !view.error.contains(".pnpm-store/"), "只说目录和数量：{}", view.error);
    assert_eq!(view.caches.iter().map(|b| (b.dir.as_str(), b.count, b.known)).collect::<Vec<_>>(), [(".pnpm-store", 300, true)]);
    assert!(!view.leftover.is_empty() && view.leftover.iter().all(|l| !l.contains(".pnpm-store")), "缓存不逐个列：{:?}", view.leftover);
    assert_eq!(git(&worktree, &["rev-parse", "HEAD"]), head, "没有提交");

    assert!(flow::clear_caches(&mut f.app, &f.project, "001", &["docs".into()]).await.is_err(), "不是缓存的不能清");
    flow::clear_caches(&mut f.app, &f.project, "001", &[".pnpm-store".into()]).await.unwrap();
    let view = f.view();
    assert!(view.caches.is_empty() && view.error.is_empty(), "{}", view.error);
    assert!(!worktree.join(".pnpm-store").exists());
    assert!(worktree.join("docs/用例/退款.md").is_file() && worktree.join("tests/test_refund.py").is_file(), "写好的内容还在");

    // 继续：告诉角色清掉了什么；它什么都不用重写，留下的内容照常提交
    std::fs::remove_file(f.tmp.path().join("messages")).unwrap();
    f.fake(ARCHITECT, "true", "true", SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert!(f.messages().contains("成批的缓存文件（.pnpm-store）"), "{}", f.messages());
    assert_eq!(f.view().summary.status, "拆任务");
    assert_eq!(git(&worktree, &["status", "--porcelain"]), "");
    assert!(!git(&worktree, &["ls-files"]).contains(".pnpm-store"));
}

/// 看进度只读不写：界面随时会刷新，这时 git status 顺手更新索引会占住 index.lock，
/// 同一工作区里系统正好在提交就报“index.lock: File exists”停下（多个需求一起跑时真实发生过）。
#[tokio::test]
async fn viewing_progress_never_writes_the_index() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    f.fake(ARCHITECT, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, "001");
    let index = std::path::PathBuf::from(git(&worktree, &["rev-parse", "--path-format=absolute", "--git-path", "index"]));
    // 内容没变、只有修改时间变了：普通的 git status 会借机重写索引
    let design = worktree.join("docs/设计/001-退款.md");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    std::fs::File::options().write(true).open(&design).unwrap().set_modified(old).unwrap();
    let before = std::fs::read(&index).unwrap();
    assert!(f.view().leftover.is_empty());
    assert!(std::fs::read(&index).unwrap() == before, "看进度时改写了索引");
    git(&worktree, &["status", "--porcelain"]);
    assert!(std::fs::read(&index).unwrap() != before, "夹具有效：不加限制的 git status 确实会改写");
}

/// 设计里列了两件要定的事（一件影响用例，一件影响设计）和一条小事。再次执行时只记一笔，不重写。
const DESIGN_ASKS: &str = "if [ -f docs/设计/001-退款.md ]; then printf '\\n按决定改过\\n' >> docs/设计/001-退款.md; else mkdir -p docs/设计; printf '# 退款\\n\\n## 待提出人决定\\n\\n### D1 状态文字\\n- 问题：两边不一样\\n- 选项A：按页面写（推荐）\\n- 选项B：用例不变\\n- 影响：用例\\n\\n### D2 存哪里\\n- 问题：没说清\\n- 选项A：存数据库（推荐）\\n- 选项B：存文件\\n- 影响：设计\\n\\n### 默认做法\\n- 编号沿用\\n' > docs/设计/001-退款.md; fi";

fn answers(list: &[(&str, &str, &str)]) -> std::collections::BTreeMap<String, crewforge_studio::decisions::Answer> {
    list.iter().map(|(id, choice, text)| (id.to_string(), crewforge_studio::decisions::Answer { choice: choice.to_string(), text: text.to_string() })).collect()
}

fn asked_for(f: &Fixture, role: &str) -> Vec<String> {
    f.app.events().unwrap().events.into_iter().filter(|e| e.kind == "run_started" && e.data["role"] == role).map(|e| e.data["instruction"].as_str().unwrap().to_string()).collect()
}

/// 角色的回复（可以多行），并结束这次执行。
fn says(text: &str) -> String {
    format!("printf '%s\\n' '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"{}\",\"usage\":{{}}}}'; exit 0", text.replace('\n', "\\n"))
}

/// 按场合回复的测试角色：核对时说 `check`，写用例时照常写、并说 `report`。
fn tester(report: &str, check: &str) -> String {
    format!("case \"$line\" in *一起核对一遍*|*只补这几条的结论*) {} ;; *) {TESTER}; {} ;; esac", says(check), says(report))
}

/// 要提出人定的事在写用例之前逐条问：没定完走不动，定完同一次点击就带着决定往下做；选的和设计写的不一样时先改设计。
#[tokio::test]
async fn decisions_are_made_before_cases_and_carried_out() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    f.fake(DESIGN_ASKS, "true", &tester("D1 已改：C-退款-001", ""), SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "待你决定", "{}", view.error);
    let asking = view.asking.unwrap();
    assert_eq!((asking.items.len(), asking.defaults.len(), asking.items[0].choices[0].recommended), (2, 1, true));

    // 没定完：点继续走不动，定一半也不行
    assert!(flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap_err().to_string().contains("还有要你定的事"));
    assert!(flow::decide(&mut f.app, &f.project, "001", &answers(&[("D1", "A", "")]), "").await.unwrap_err().to_string().contains("D2 还没定"));
    assert!(asked_for(&f, "tester").is_empty(), "没定完不写用例");

    // D1 按推荐，D2 选了另一个：先让架构师改设计，再让测试写用例，一次点击
    flow::decide(&mut f.app, &f.project, "001", &answers(&[("D1", "A", ""), ("D2", "B", "只存三个月")]), "").await.unwrap();
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    let view = f.view();
    assert_eq!((view.summary.status.as_str(), view.error.as_str()), ("拆任务", ""));
    let architect = asked_for(&f, "architect");
    assert!(architect.len() == 2 && architect[1].contains("提出人定了 D2") && architect[1].contains("只存三个月"), "{architect:?}");
    let tester = asked_for(&f, "tester");
    assert!(tester.len() == 1 && tester[0].contains("D1 状态文字") && tester[0].contains("选项A：按页面写") && tester[0].contains("存文件；提出人补充：只存三个月") && tester[0].contains("编号沿用"), "{tester:?}");
    let design = &view.designs[0].content;
    assert!(design.contains("- 决定：选项A：按页面写（提出人，") && design.contains("按决定改过"), "决定留在设计里：{design}");
    assert!(flow::decide(&mut f.app, &f.project, "001", &answers(&[]), "").await.is_err(), "不在等决定时不能再定");
}

/// 都按推荐的定：设计本来就是这么写的，不用再找架构师。
#[tokio::test]
async fn taking_every_recommendation_goes_straight_to_the_cases() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    f.fake(DESIGN_ASKS, "true", &tester("D1 已改：C-退款-001", ""), SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    flow::decide(&mut f.app, &f.project, "001", &answers(&[("D1", "A", ""), ("D2", "A", "")]), "").await.unwrap();
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "拆任务", "{}", f.view().error);
    assert_eq!(asked_for(&f, "architect").len(), 1);
}

/// 格式不对的不给人看半成品，退回架构师改；一直改不对就停下说明。
#[tokio::test]
async fn badly_written_questions_go_back_to_the_architect() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    let bad = "mkdir -p docs/设计; printf '# 退款\\n\\n## 和代码不一致的地方（由提出人定）\\n\\n- 文字不一样\\n' > docs/设计/001-退款.md";
    f.fake(bad, "true", TESTER, SPLIT);
    let error = flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap_err().to_string();
    assert!(error.contains("不要另起一节"), "{error}");
    assert_eq!(f.view().summary.status, "设计");
    assert_eq!(asked_for(&f, "architect").len(), 3);
    let good = "printf '# 退款\\n' > docs/设计/001-退款.md";
    f.fake(good, "true", TESTER, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "用例", "{}", f.view().error);
}

/// 拆任务时又发现要定的事：不能写进清单带过去，要停下来问；影响用例的先改用例，再回来拆。
#[tokio::test]
async fn questions_found_while_splitting_stop_the_flow_and_reach_the_cases() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    // 第一次把待定的写进清单；被退回后改成提出来；定完再正常拆
    let split = format!(
        "case \"$line\" in *那里没有人会问他。真要他定的*) rm docs/任务/001-退款.md; {} ;; *超期怎么算*) {SPLIT} ;; *) {SPLIT}; printf '\\n## 待提出人决定\\n\\n- 超期怎么算\\n' >> docs/任务/001-退款.md ;; esac",
        "printf '%s\\n' '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"要提出人决定：\\n### D1 超期怎么算\\n- 问题：两种读法\\n- 选项A：按自然日（推荐）\\n- 选项B：按工作日\\n- 影响：用例\",\"usage\":{}}'; exit 0"
    );
    f.fake(ARCHITECT, "true", &tester("D1 不用改：用例本来就按自然日", ""), &split);
    for _ in 0..3 {
        flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    }
    let view = f.view();
    assert_eq!(view.summary.status, "待你决定", "{}", view.error);
    assert_eq!(view.asking.unwrap().items[0].title, "超期怎么算");
    let before = asked_for(&f, "tester").len();
    flow::decide(&mut f.app, &f.project, "001", &answers(&[("D1", "", "按自然日，含当天")]), "").await.unwrap();
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "拆任务", "{}", f.view().error);
    let tester = asked_for(&f, "tester");
    assert!(tester.len() == before + 1 && tester.last().unwrap().contains("按自然日，含当天"), "先让测试改用例");
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "核对", "{}", view.error);
    assert!(view.decisions.is_empty() && !view.tasks.is_empty());
}

/// 测试写用例时也能停下来问；架构师按意见改设计时动了定过的事，系统恢复原样。
#[tokio::test]
async fn the_tester_can_ask_and_decisions_survive_later_edits() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    let ask = "printf '%s\\n' '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"要提出人决定：\\n### D1 谁能退\\n- 问题：没写\\n- 选项A：本人（推荐）\\n- 选项B：客服\\n- 影响：用例\",\"usage\":{}}'; exit 0";
    f.fake(ARCHITECT, "true", ask, SPLIT);
    for _ in 0..2 {
        flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    }
    assert_eq!(f.view().summary.status, "待你决定", "{}", f.view().error);
    f.fake(ARCHITECT, "true", &tester("D1 已改：C-退款-001", ""), SPLIT);
    flow::decide(&mut f.app, &f.project, "001", &answers(&[("D1", "B", "")]), "").await.unwrap();
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "拆任务", "{}", f.view().error);
    // ARCHITECT 会把设计整个重写成一行
    flow::revise(&mut f.app, &f.project, "001", Role::Architect, "写清楚一点", &Deny, &seen).await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "拆任务");
    assert!(view.designs[0].content.contains("- 决定：选项B：客服（提出人，"), "{}", view.designs[0].content);
}

/// 走到“写用例”，D1（影响用例）和 D2 都按推荐定了，还没让测试写。
async fn decided_fixture(tester: &str, developer: &str, architect_check: &str) -> Fixture {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    let architect = format!("case \"$line\" in *一起核对一遍*|*只补这几条的结论*) {} ;; *) {DESIGN_ASKS} ;; esac", says(architect_check));
    f.fake(&architect, developer, tester, SPLIT);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    flow::decide(&mut f.app, &f.project, "001", &answers(&[("D1", "A", ""), ("D2", "A", "")]), "").await.unwrap();
    f
}

/// 系统核对测试有没有照做：没回报、说改了其实没改、留着“没定”的字样，都退回去；一直不改就停下，说清缺哪条。
#[tokio::test]
async fn claims_that_do_not_hold_are_sent_back_to_the_tester() {
    let seen = Roles::default();
    for (report, extra, want) in [
        ("写好了", "", "D1 没有回报"),
        ("D1 已改：C-退款-009", "", "没有 C-退款-009"),
        ("D1 已改", "", "没列出改在哪几条用例"),
        ("D1 不用改", "", "没写原因"),
        ("D1 已改：C-退款-001", "echo '待提出人定：文字' >> docs/用例/退款.md;", "还留着没定的字样"),
    ] {
        let mut f = decided_fixture(&format!("{TESTER}; {extra} {}", says(report)), "true", "").await;
        let error = flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap_err().to_string();
        assert!(error.contains(want), "{report}：{error}");
        assert_eq!(f.view().summary.status, "用例", "停在写用例");
        assert_eq!(asked_for(&f, "tester").len(), 3);
        assert!(!f.view().designs[0].content.contains("- 落实："));
    }
}

/// 用例早就写过，提出人后来才定：说改了却没动过的看得出来。
#[tokio::test]
async fn a_case_untouched_since_the_decision_does_not_count_as_changed() {
    let mut f = fixture();
    let seen = Roles::default();
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    // 拆任务时才提出来，那时用例已经写好
    let split = format!("case \"$line\" in *超期怎么算*) {SPLIT} ;; *) {} ;; esac", says("要提出人决定：\n### D1 超期怎么算\n- 问题：两种读法\n- 选项A：按自然日（推荐）\n- 选项B：按工作日\n- 影响：用例"));
    f.fake(ARCHITECT, "true", &tester("D1 已改：C-退款-001", ""), &split);
    for _ in 0..3 {
        flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    }
    flow::decide(&mut f.app, &f.project, "001", &answers(&[("D1", "A", "")]), "").await.unwrap();
    // TESTER 每次写的内容都一样，等于没改
    let error = flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap_err().to_string();
    assert!(error.contains("C-退款-001 在提出人决定之后没有改过"), "{error}");
    let really = format!("{TESTER}; echo '按自然日算。' >> docs/用例/退款.md; {}", says("D1 已改：C-退款-001"));
    f.fake(ARCHITECT, "true", &really, &split);
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "拆任务", "{}", view.error);
    assert!(view.designs[0].content.contains("- 落实：C-退款-001"), "{}", view.designs[0].content);
}

/// 三方核对逐条写结论：都说落实了才过；漏写的再问一次；有一个说没落实就停下，测试自己说了不算。
#[tokio::test]
async fn every_role_confirms_every_decision() {
    let seen = Roles::default();
    let all = "核对通过\nD1 已落实\nD2 已落实";
    let mut f = decided_fixture(&tester("D1 已改：C-退款-001", all), &says(all), all).await;
    for _ in 0..3 {
        flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    }
    assert_eq!(f.view().summary.status, "待实施", "{}", f.view().error);

    // 开发第一行写了通过，但说 D1 没落实；架构师漏了 D2，补问后补上
    let architect = format!("核对通过\nD1 已落实");
    let mut f = decided_fixture(&tester("D1 已改：C-退款-001", all), &says("核对通过\nD1 没落实：003 漏改\nD2 已落实"), &architect).await;
    let script = f.tmp.path().join("fake");
    let text = std::fs::read_to_string(&script).unwrap().replacen("*只补这几条的结论*) printf", &format!("*缺省占位*) printf"), 1).replacen("case \"$line\" in *一起核对一遍*", &format!("case \"$line\" in *只补这几条的结论*) {} ;; *一起核对一遍*", says("D2 已落实")), 1);
    std::fs::write(&script, text).unwrap();
    for _ in 0..3 {
        flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    }
    let view = f.view();
    assert_eq!(view.summary.status, "核对有问题");
    let by = |role: &str| view.checks.iter().find(|c| c.role == role).unwrap();
    assert!(by("测试").ok && by("架构师").ok, "补上的算数：{:?}", view.checks);
    assert!(!by("开发").ok && by("开发").text.contains("D1 没有写“已落实”"), "{}", by("开发").text);
}

/// 用例文件里以前的修订记录写着“待提出人定”：是历史，不算没清干净，不能逼着测试去改它。
#[tokio::test]
async fn old_revision_records_are_not_mistaken_for_open_questions() {
    let seen = Roles::default();
    let history = "| 2026-12-24 | 迁移，标注 D1 待提出人定。 |";
    let mut f = decided_fixture(&format!("{TESTER}; echo '{history}' >> docs/用例/退款.md; {}", says("D1 已改：退款.md")), "true", "").await;
    flow::advance(&mut f.app, &f.project, "001", &Deny, &seen).await.unwrap();
    assert_eq!(f.view().summary.status, "拆任务", "{}", f.view().error);
    assert_eq!(asked_for(&f, "tester").len(), 1, "一次就过");
}

/// 用例页的“跑单元测试”：项目自己的测试没有用例编号也能跑，显示整套的总结果；没过时说得出哪里没过，能停。
#[tokio::test]
async fn the_whole_unit_suite_runs_without_numbered_cases() {
    use crewforge_studio::cases;
    let mut f = fixture();
    let quiet = Roles::default();
    let wire = |command: &str| {
        let gates = serde_json::json!({"gates": {"unit": {"status": "已接入", "command": command, "count_pattern": "Tests run: (\\d+)"}}});
        std::fs::write(f.project.path.join("quality-gates.json"), gates.to_string()).unwrap();
    };
    let project = f.project.clone();
    let last = |app: &AppData| cases::view(app, &project).unwrap().unit_last.unwrap();

    wire("echo 'Tests run: 30'; echo 'Tests run: 12'");
    cases::run(&mut f.app, &project, &cases::Scope::All, &quiet).await.unwrap();
    let l = last(&f.app);
    assert_eq!((l.ok, l.summary.as_str(), l.detail.as_str()), (true, "全部通过，共 42 个测试", ""));

    wire("echo 'Tests run: 30'; echo '[ERROR]   BackupTest.keeps:12 expected 4 but was 2'; echo '[ERROR] Re-run Maven using the -X switch'; exit 1");
    cases::run(&mut f.app, &project, &cases::Scope::All, &quiet).await.unwrap();
    let l = last(&f.app);
    assert_eq!((l.ok, l.summary.as_str(), l.detail.as_str()), (false, "没通过，停下前跑了 30 个测试", "[ERROR]   BackupTest.keeps:12 expected 4 but was 2"));

    wire("echo 'Error response from daemon: No such container: mysql'; exit 1");
    cases::run(&mut f.app, &project, &cases::Scope::All, &quiet).await.unwrap();
    assert!(last(&f.app).summary.contains("要先启动 Docker 容器 mysql"), "{:?}", last(&f.app));
    wire("true");
    cases::run(&mut f.app, &project, &cases::Scope::All, &quiet).await.unwrap();
    assert!(!last(&f.app).ok && last(&f.app).summary.contains("一个测试都没跑到"));

    // 只看某个需求时仍要有带编号的用例
    assert!(cases::run(&mut f.app, &project, &cases::Scope::Requirement("001".into()), &quiet).await.is_err());

    // 跑的过程中看得到跑到哪了
    use crewforge_studio::{progress, session::UNIT_TEST};
    let lines = "echo '== 后端'; echo '[INFO] Tests run: 7, Failures: 1, Errors: 0, Skipped: 0, Time elapsed: 0.1 s -- in a.B'";
    wire(lines);
    cases::run(&mut f.app, &project, &cases::Scope::All, &quiet).await.unwrap();
    let slow = format!("{lines}; sleep 300");
    wire(&slow);
    let stopper = async {
        let seen = loop {
            match progress::of(&project.id).remove(UNIT_TEST) {
                Some(p) if p.done > 0 => break p,
                _ => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
            }
        };
        assert_eq!((seen.phase.as_str(), seen.done, seen.failed), ("后端", 7, 1));
        assert!(seen.last.is_none(), "换了命令，不拿以前的来比");
        assert!(crewforge_studio::session::stop(&project.id, UNIT_TEST));
    };
    let (stopped, ()) = tokio::time::timeout(std::time::Duration::from_secs(60), async { tokio::join!(cases::run(&mut f.app, &project, &cases::Scope::All, &quiet), stopper) }).await.expect("停止后马上返回");
    assert!(stopped.unwrap_err().to_string().contains("已由你停止"));
    assert!(progress::of(&project.id).is_empty(), "停下后不再显示进度");
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(f.app.root().join("progress").join(format!("{}.json", project.id))).unwrap()).unwrap();
    assert_eq!(saved[lines]["done"], 7);
    assert!(saved.get(&slow).is_none(), "半路停下的不当成上次的结果");
}

/// 起草期间别的需求改了用例并合进主分支：不算这个需求改的。
#[tokio::test]
async fn cases_changed_by_another_requirement_are_not_recorded_here() {
    let mut f = fixture();
    f.fake(ARCHITECT, "true", TESTER, SPLIT);
    let old = |body: &str| {
        std::fs::create_dir_all(f.project.path.join("docs/用例")).unwrap();
        std::fs::write(f.project.path.join("docs/用例/换货.md"), format!("# 换货\n\n## C-换货-001 可换货\n类型：单元　验证：自动\n\n{body}\n")).unwrap();
        commit_all(&f.project.path, body);
    };
    old("七天内");
    flow::create_requirement(&f.project, "退款", "M", "能退款").await.unwrap();
    flow::advance(&mut f.app, &f.project, "001", &Deny, &Roles::default()).await.unwrap();
    old("十天内");
    flow::advance(&mut f.app, &f.project, "001", &Deny, &Roles::default()).await.unwrap();
    let view = f.view();
    assert_eq!(view.summary.status, "拆任务", "{}", view.error);
    let line = view.requirement.content.lines().find(|l| l.starts_with("改动用例：")).unwrap().to_string();
    assert_eq!(line, "改动用例：C-退款-001");
}
