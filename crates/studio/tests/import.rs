//! 已有的目录进 Crewforge：预检只看不写；移除过的 Crewforge 项目能登记回来。

use crewforge_store::app::{AppData, Basics, Company, Project};
use crewforge_engine::provider::claude::{AgentEvent, ApprovalRequest, Decision};
use crewforge_studio::flow::{self, Observer};
use crewforge_studio::import::{self, Confirmation, Kind, Preflight, Step, Verdict, preflight, reconnect};
use crewforge_studio::manage;
use crewforge_studio::role::Role;
use crewforge_studio::session::Approver;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["-c", "core.quotepath=false", "-c", "user.name=某人", "-c", "user.email=someone@example.com", "-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn basics<'a>(name: &'a str, description: &'a str, scope: &'a str) -> Basics<'a> {
    Basics { name, description, scope }
}

struct Fixture {
    tmp: tempfile::TempDir,
    app: AppData,
    company: Company,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = AppData::open(tmp.path().join("data")).unwrap();
        let company = app.create_company("公司", "").unwrap();
        Self { tmp, app, company }
    }

    /// 一个和 Crewforge 无关的仓库。
    fn plain(&self, files: &[(&str, &str)]) -> PathBuf {
        let dir = self.tmp.path().join("old");
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        commit(&dir, &[&[("src/main.py", "print(1)\n")], files].concat());
        dir
    }

    fn project(&mut self) -> Project {
        self.app.create_project_with_scope(&self.company.id, "商店", "算退款", "做：退款", &self.tmp.path().join("shop")).unwrap()
    }

    async fn look(&self, path: &Path) -> Preflight {
        preflight(&self.app, path).await.unwrap()
    }

    async fn blocked(&self, path: &Path, reason: &str) {
        let found = self.look(path).await;
        assert_eq!(found.kind, Kind::Blocked, "{found:?}");
        assert!(found.problems.join("\n").contains(reason), "{found:?}");
    }
}

fn commit(dir: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "改动"]);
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
async fn ordinary_repository_is_importable_and_left_untouched() {
    let mut f = Fixture::new();
    let dir = f.plain(&[("AGENTS.md", "# 老项目\n"), ("docs/说明.md", "旧文档\n")]);
    std::fs::write(dir.join("草稿.txt"), "没提交").unwrap();
    let state = || (git(&dir, &["status", "--porcelain"]), git(&dir, &["for-each-ref"]), std::fs::read_to_string(dir.join(".git/config")).unwrap());
    let before = state();

    let found = f.look(&dir).await;
    assert_eq!((found.kind, found.name.as_str(), found.branch.as_str()), (Kind::Importable, "老项目", "main"), "{found:?}");
    assert!(found.notes.join("").contains("没提交的改动"), "{found:?}");
    let error = reconnect(&mut f.app, &f.company.id, basics("老项目", "", ""), &dir).await.unwrap_err();
    assert!(error.to_string().contains("还不是 Crewforge 项目"), "{error}");
    assert_eq!(state(), before, "预检不写任何东西");
    assert!(f.app.projects().unwrap().is_empty());
}

#[tokio::test]
async fn unusable_directories_are_refused_with_a_reason() {
    let mut f = Fixture::new();
    let root = f.tmp.path().to_path_buf();
    f.blocked(Path::new("相对路径"), "绝对路径").await;
    f.blocked(&root.join("没有"), "不存在").await;
    let empty = root.join("empty");
    std::fs::create_dir(&empty).unwrap();
    f.blocked(&empty, "不是 git 仓库").await;
    git(&empty, &["init", "-q", "-b", "main"]);
    f.blocked(&empty, "没有任何提交").await;
    let bare = root.join("bare");
    git(&root, &["init", "-q", "--bare", "bare"]);
    f.blocked(&bare, "裸仓库").await;

    let dir = f.plain(&[]);
    f.blocked(&dir.join("src"), "根目录").await;
    let extra = root.join("extra");
    git(&dir, &["worktree", "add", "-q", "-b", "side", extra.to_str().unwrap()]);
    f.blocked(&extra, "附加工作区").await;
    git(&dir, &["checkout", "-q", "--detach"]);
    f.blocked(&dir, "游离 HEAD").await;

    let project = f.project();
    f.blocked(&project.path, "已经登记为项目“商店”").await;
    let link = root.join("link");
    std::os::unix::fs::symlink(&project.path, &link).unwrap();
    f.blocked(&link, "已经登记为项目“商店”").await;
}

#[tokio::test]
async fn branches_crewforge_would_take_over_are_refused() {
    let f = Fixture::new();
    let dir = f.plain(&[]);
    for branch in ["review", "Upgrade", "arch/v2", "req/001", "vibe"] {
        git(&dir, &["branch", branch]);
        f.blocked(&dir, branch).await;
        git(&dir, &["branch", "-D", branch]);
    }
    git(&dir, &["branch", "review-notes"]);
    assert_eq!(f.look(&dir).await.kind, Kind::Importable, "只是名字相近的不拦");
}

/// 老项目本来就有这些目录：不带编号的是普通文档，不拦；带编号的会和 Crewforge 自己的混在一起，格式不对才拦。
#[tokio::test]
async fn only_numbered_documents_can_clash_with_crewforge() {
    let f = Fixture::new();
    let dir = f.plain(&[
        ("docs/需求/001-退款.md", "# 退款\n\n状态：草稿\n"),
        ("docs/设计/001-退款.md", "# 设计\n"),
        ("docs/用例/退款.md", "# 退款\n\n## C-退款-001 可退\n类型：单元　验证：自动\n"),
        ("docs/设计/架构总览.md", "原来的设计\n"),
        ("docs/设计/README.md", "目录\n"),
        ("docs/设计/2025/002-旧.md", "子目录里的不会被读\n"),
        ("docs/需求/登录.md", "随便写的\n"),
        ("docs/bug/闪退.md", "随便写的\n"),
        ("docs/用例/说明.md", "随便写的\n"),
    ]);
    let found = f.look(&dir).await;
    assert_eq!(found.kind, Kind::Importable, "{found:?}");

    commit(&dir, &[("docs/需求/002-登录.md", "别的格式\n"), ("docs/设计/003-缓存.md", "x\n"), ("docs/任务/004-旧.md", "x\n"), ("docs/bug/B001-闪退.md", "x\n"), ("docs/用例/登录.md", "## C-登录-001 能登录\n正文\n")]);
    for (file, why) in [
        ("docs/需求/002-登录.md", "状态："),
        ("docs/设计/003-缓存.md", "没有同名的需求"),
        ("docs/任务/004-旧.md", "没有同编号的需求"),
        ("docs/bug/B001-闪退.md", "用例："),
        ("docs/用例/登录.md", "类型："),
    ] {
        f.blocked(&dir, file).await;
        f.blocked(&dir, why).await;
    }
    assert!(!f.look(&dir).await.problems.join("").contains("架构总览"));
}

/// 拿真实的仓库预检，只看不写：CREWFORGE_TRY_REPO=/路径 cargo test -p crewforge-studio --test import real_repository -- --ignored --nocapture
#[tokio::test]
#[ignore = "要用 CREWFORGE_TRY_REPO 指定仓库"]
async fn real_repository_preflight() {
    let f = Fixture::new();
    println!("{:#?}", f.look(Path::new(&std::env::var("CREWFORGE_TRY_REPO").unwrap())).await);
}

/// 文件齐全但没有 Crewforge 的提交：分支是用户自己的，不能当成 Crewforge 项目登记。
#[tokio::test]
async fn hand_adopted_framework_is_not_mistaken_for_a_crewforge_project() {
    let mut f = Fixture::new();
    let project = f.project();
    let copy = f.tmp.path().join("copy");
    std::fs::create_dir(&copy).unwrap();
    git(&copy, &["init", "-q", "-b", "main"]);
    git(&copy, &["--work-tree", project.path.to_str().unwrap(), "add", "-A"]);
    git(&copy, &["commit", "-q", "-m", "手工接入"]);
    git(&copy, &["reset", "-q", "--hard"]);
    assert_eq!(f.look(&copy).await.kind, Kind::Importable);
    git(&copy, &["branch", "review"]);
    f.blocked(&copy, "review").await;
}

#[tokio::test]
async fn removed_project_comes_back_with_its_id_requirements_and_branches() {
    let mut f = Fixture::new();
    let project = f.project();
    flow::create_requirement(&project, "退款", "M", "能退款").await.unwrap();
    git(&project.path, &["branch", "arch"]);
    git(&project.path, &["branch", "req/001"]);
    for round in 1..=2 {
        manage::delete_project(&mut f.app, &project.id).await.unwrap();
        let head = git(&project.path, &["for-each-ref"]);
        let found = f.look(&project.path).await;
        assert_eq!((found.kind, found.name.as_str(), found.description.as_str(), found.scope.as_str()), (Kind::Crewforge, "商店", "算退款", "做：退款"), "第 {round} 次：{found:?}");
        let back = reconnect(&mut f.app, &f.company.id, basics(&found.name, &found.description, &found.scope), &project.path).await.unwrap();
        assert_eq!(back, project, "编号不变，事件接得上");
        assert_eq!(git(&project.path, &["for-each-ref"]), head, "不动仓库");
        assert_eq!(flow::list(f.app.root(), &back).unwrap()[0].name, "退款");
    }
    assert!(reconnect(&mut f.app, &f.company.id, basics("商店", "", ""), &project.path).await.is_err(), "不能重复登记");
}

/// 换了位置的克隆、同一个位置换成了别的项目，都不能接上原来的记录。
#[tokio::test]
async fn another_repository_gets_its_own_id() {
    let mut f = Fixture::new();
    let project = f.project();
    let clone = f.tmp.path().join("clone");
    git(f.tmp.path(), &["clone", "-q", project.path.to_str().unwrap(), "clone"]);
    let found = f.look(&clone).await;
    assert_eq!(found.kind, Kind::Crewforge, "{found:?}");
    assert!(found.notes.join("").contains("core.hooksPath"), "{found:?}");
    let first = reconnect(&mut f.app, &f.company.id, basics("克隆", "", ""), &clone).await.unwrap();
    assert_ne!(first.id, project.id);
    // 登记回来的再移除，还认得出是同一个
    manage::delete_project(&mut f.app, &first.id).await.unwrap();
    assert_eq!(reconnect(&mut f.app, &f.company.id, basics("克隆", "", ""), &clone).await.unwrap().id, first.id);

    // 原来的位置换成一个更早建的 Crewforge 项目
    manage::delete_project(&mut f.app, &project.id).await.unwrap();
    let out = Command::new("git")
        .current_dir(&project.path)
        .args(["-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", "commit", "-q", "--amend", "--no-edit"])
        .envs([("GIT_COMMITTER_DATE", "2020-01-01T00:00:00Z"), ("GIT_COMMITTER_NAME", "x"), ("GIT_COMMITTER_EMAIL", "x@example.com")])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let other = reconnect(&mut f.app, &f.company.id, basics("另一个", "", ""), &project.path).await.unwrap();
    assert_ne!(other.id, project.id);
}

// ---- 导入普通仓库：调查、确认、基线 ----

struct Deny;
impl Approver for Deny {
    async fn ask(&self, _: Role, _: &ApprovalRequest, _: &str) -> Decision {
        Decision::Deny("测试里没人批准".into())
    }
}
struct Quiet;
impl Observer for Quiet {
    fn event(&self, _: Role, _: &AgentEvent) {}
    fn changed(&self) {}
}

const TESTS: &str = "import unittest\n\nclass Case(unittest.TestCase):\n    def test_ok(self):\n        self.assertTrue(True)\n\n    def test_old_bug(self):\n        self.assertEqual(1, 2)\n";
const COMMAND: &str = "python3 -m unittest -v test_shop";

impl Fixture {
    async fn importing(&mut self) -> Project {
        let dir = self.plain(&[("README.md", "# 商店\n"), ("docs/老文档.md", "旧\n"), ("test_shop.py", TESTS)]);
        import::start(&mut self.app, &self.company.id, basics("商店", "卖东西", ""), &dir).await.unwrap()
    }

    /// 第 n 次被调用时用第 n 份回复（用完了重复最后一份），回复前先执行 `before`。
    fn architect(&self, before: &str, replies: &[&str]) {
        let dir = self.tmp.path().join("fake");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (i, reply) in replies.iter().enumerate() {
            let line = serde_json::json!({"type": "result", "subtype": "success", "is_error": false, "result": reply, "usage": {}});
            std::fs::write(dir.join(format!("{}.json", i + 1)), format!("{line}\n")).unwrap();
        }
        let script = format!(
            "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" >> '{dir}/messages'\necho '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"x\"}}'\n{before}\n\
             n=$(wc -l < '{dir}/messages' | tr -d ' ')\n[ -f \"{dir}/$n.json\" ] || n={last}\ncat \"{dir}/$n.json\"\n",
            dir = dir.display(),
            last = replies.len()
        );
        let path = dir.join("cli");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        // 开发和测试也要指到假的，否则会去启动真的 CLI
        let reviewer = self.tmp.path().join("reviewer");
        if !reviewer.exists() {
            self.reviewers("核对通过", "核对通过", "核对通过");
        }
        let toml: String = [("architect", &path), ("developer", &reviewer), ("tester", &reviewer)].iter().map(|(role, p)| format!("[{role}]\nprogram = \"{}\"\n", p.display())).collect();
        std::fs::write(self.app.root().join("roles.toml"), toml).unwrap();
    }

    /// 假的开发和测试：第一步写自己的结论，对照时按给的回复，再次核对时回 `again`。
    /// 每次执行记一行：角色、哪一步、当时看不看得到草稿和接入记录、有没有续接会话。
    fn reviewers(&self, developer: &str, tester: &str, again: &str) {
        let dir = self.tmp.path();
        let reply = |text: &str| format!("printf '%s\\n' '{}'", serde_json::json!({"type": "result", "subtype": "success", "is_error": false, "result": text, "usage": {}}));
        let script = format!(
            "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" >> '{log}.messages'\ncase \"$*\" in *你是开发*) who=开发 ;; *你是测试*) who=测试 ;; *) who=别人 ;; esac\n\
             case \"$line\" in *独立*看代码*) step=独立 ;; *多了别人起草*) step=对照 ;; *) step=再看 ;; esac\n\
             draft=无; [ -f docs/技术地图.md ] && draft=有; record=无; [ -f docs/接入记录.md ] && record=有; resumed=新; case \"$*\" in *--resume*) resumed=续 ;; esac\n\
             echo \"$who $step 草稿$draft 记录$record $resumed\" >> '{log}'\necho '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"x\"}}'\n\
             case \"$who$step\" in *独立) {own} ;; 开发对照) {developer} ;; 测试对照) {tester} ;; *) {again} ;; esac\n",
            log = dir.join("reviews").display(),
            own = reply("自己的结论"),
            developer = reply(developer),
            tester = reply(tester),
            again = reply(again),
        );
        let path = dir.join("reviewer");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_file(dir.join("reviews"));
        let _ = std::fs::remove_file(dir.join("reviews.messages"));
    }

    fn reviews(&self) -> Vec<String> {
        std::fs::read_to_string(self.tmp.path().join("reviews")).unwrap_or_default().lines().map(str::to_string).collect()
    }

    fn messages(&self) -> Vec<String> {
        std::fs::read_to_string(self.tmp.path().join("fake/messages")).unwrap_or_default().lines().map(str::to_string).collect()
    }
}

fn report(docs: &[&str]) -> String {
    let docs: Vec<_> = docs.iter().map(|d| serde_json::json!({"path": d, "category": "说明", "trust": "与代码一致", "basis": "对照过", "action": "只登记"})).collect();
    let checklist: Vec<_> = (1..=17).map(|no| serde_json::json!({"no": no, "status": "现状", "note": "有"})).collect();
    let report = serde_json::json!({
        "summary": "一个商店", "verified": ["Python：src/main.py"], "covered": "全部", "skipped": "无",
        "commands": [{"kind": "test", "command": COMMAND, "basis": "test_shop.py"}],
        "docs": docs, "checklist": checklist,
        "questions": [{"question": "做不做物流", "basis": "代码里没有", "options": [{"label": "不做", "description": ""}, {"label": "以后做", "description": ""}]}],
    });
    format!("调查完了。\n```json\n{report}\n```")
}

fn confirmation(command: &str) -> Confirmation {
    Confirmation {
        commands: vec![import::Command { kind: "test".into(), command: command.into(), basis: String::new() }],
        answers: [("做不做物流".to_string(), "不做".to_string()), ("没问过的".to_string(), "x".to_string())].into(),
        corrections: "不是商店，是书店".into(),
        timeout_minutes: 1,
    }
}

#[tokio::test]
async fn import_surveys_waits_for_confirmation_then_records_the_baseline() {
    let mut f = Fixture::new();
    let project = f.importing().await;
    let main = || (git(&project.path, &["status", "--porcelain"]), git(&project.path, &["rev-parse", "main"]), git(&project.path, &["branch", "--show-current"]));
    let before = main();
    // 第一份漏了一篇文档，退回后补齐
    f.architect("", &[&report(&["README.md"]), &report(&["README.md", "docs/老文档.md"])]);
    import::survey(&mut f.app, &project, "", &Deny, &Quiet).await.unwrap();
    let messages = f.messages();
    assert_eq!(messages.len(), 2);
    assert!(messages[0].contains("docs/老文档.md") && messages[0].contains("项目记忆") && messages[0].contains("主分支是 main"), "带上文档清单、接入清单和主分支");
    assert!(messages[1].contains("漏了这些文档：docs/老文档.md"), "{}", messages[1]);
    let view = import::view(&f.app, &project).await.unwrap();
    assert_eq!((view.state.step, view.state.commands[0].command.as_str(), view.moved, view.verdict), (Step::Confirm, COMMAND, false, None));

    assert!(import::baseline(&mut f.app, &project, &Quiet).await.is_err(), "没确认不能运行命令");
    let given = confirmation(&format!("touch 产物; {COMMAND}"));
    import::confirm(&mut f.app, &project, given).unwrap();
    import::baseline(&mut f.app, &project, &Quiet).await.unwrap();
    let view = import::view(&f.app, &project).await.unwrap();
    let state = &view.state;
    assert_eq!((state.step, view.verdict), (Step::Done, Some(Verdict::Excludable)), "{state:?}");
    // 括号里的写法随 Python 版本不同
    assert!(state.outcomes[0].failing.len() == 1 && state.outcomes[0].failing[0].starts_with("test_old_bug (test_shop.Case"), "{state:?}");
    assert_eq!(state.touched, ["产物"], "命令产生的文件要告诉人");
    assert_eq!(state.answers.iter().collect::<Vec<_>>(), [(&"做不做物流".to_string(), &"不做".to_string())], "没问过的不记");
    assert_eq!(state.corrections, "不是商店，是书店");
    assert_eq!(main(), before, "主目录和主分支不变");
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&project.path, "import");
    assert_eq!(git(&worktree, &["status", "--porcelain"]), "", "工作区还原");

    // 主分支又有提交：提示；带意见重新调查后之前的确认和基线作废
    commit(&project.path, &[("src/new.py", "x = 1\n")]);
    assert!(import::view(&f.app, &project).await.unwrap().moved);
    f.architect("", &[&report(&["README.md", "docs/老文档.md"])]);
    import::survey(&mut f.app, &project, "漏看了 src/new.py", &Deny, &Quiet).await.unwrap();
    assert!(f.messages()[0].contains("漏看了 src/new.py"));
    let view = import::view(&f.app, &project).await.unwrap();
    assert!(!view.moved && view.state.outcomes.is_empty() && view.state.answers.is_empty(), "{:?}", view.state);
    assert_eq!(view.state.step, Step::Confirm);
}

#[tokio::test]
async fn survey_problems_are_kept_and_can_be_retried() {
    let mut f = Fixture::new();
    let project = f.importing().await;
    f.architect("", &["没有报告"]);
    let error = import::survey(&mut f.app, &project, "", &Deny, &Quiet).await.unwrap_err().to_string();
    assert!(error.contains("json") && f.messages().len() == 3, "{error}");
    let state = import::view(&f.app, &project).await.unwrap().state;
    assert_eq!((state.step, state.error.is_empty()), (Step::Survey, false), "停在这一步，留下原因");
    assert!(import::confirm(&mut f.app, &project, confirmation("true")).is_err(), "没有结论不能确认");

    // 调查只看不改：改了文件就撤销，不算数
    f.architect("echo 改了 >> README.md; touch 新文件", &[&report(&["README.md", "docs/老文档.md"])]);
    let error = import::survey(&mut f.app, &project, "", &Deny, &Quiet).await.unwrap_err().to_string();
    assert!(error.contains("README.md") && error.contains("只看不改"), "{error}");

    f.architect("", &[&report(&["README.md", "docs/老文档.md"])]);
    import::survey(&mut f.app, &project, "", &Deny, &Quiet).await.unwrap();
    assert!(import::view(&f.app, &project).await.unwrap().state.error.is_empty());
}

#[tokio::test]
async fn stopping_the_baseline_ends_the_command_and_keeps_the_step() {
    let mut f = Fixture::new();
    let project = f.importing().await;
    f.architect("", &[&report(&["README.md", "docs/老文档.md"])]);
    import::survey(&mut f.app, &project, "", &Deny, &Quiet).await.unwrap();
    let mark = f.tmp.path().join("started");
    let late = f.tmp.path().join("late");
    import::confirm(&mut f.app, &project, confirmation(&format!("touch '{}'; sleep 3; touch '{}'", mark.display(), late.display()))).unwrap();
    let stop = async {
        while !mark.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(crewforge_studio::session::stop(&project.id, "import"));
    };
    let (result, ()) = tokio::join!(import::baseline(&mut f.app, &project, &Quiet), stop);
    assert!(result.unwrap_err().to_string().contains("停止"));
    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
    assert!(!late.exists(), "命令也停了");
    let state = import::view(&f.app, &project).await.unwrap().state;
    assert_eq!((state.step, state.error.is_empty()), (Step::Baseline, false));
}

#[tokio::test]
async fn an_importing_project_cannot_do_anything_else_and_can_be_abandoned() {
    let mut f = Fixture::new();
    let project = f.importing().await;
    assert!(import::history(&f.app, &project).unwrap().is_none(), "还没导入完");
    let error = flow::create_requirement(&project, "退款", "M", "x").await.unwrap_err().to_string();
    assert!(error.contains("还在导入"), "{error}");
    f.architect("", &[&report(&["README.md", "docs/老文档.md"])]);
    assert!(crewforge_studio::arch::send(&mut f.app, &project, "你好", &Deny, &Quiet).await.is_err());
    assert!(f.messages().is_empty(), "没有启动角色");

    import::survey(&mut f.app, &project, "", &Deny, &Quiet).await.unwrap();
    // 主分支被改写过，不能误当成 import 分支上有别的提交
    git(&project.path, &["commit", "-q", "--amend", "-m", "改写"]);
    // 有别的提交时停下，什么都不动
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&project.path, "import");
    commit(&worktree, &[("自己加的.txt", "x")]);
    assert!(manage::delete_project(&mut f.app, &project.id).await.unwrap_err().to_string().contains("没有的提交"));
    assert!(worktree.exists() && f.app.projects().unwrap().len() == 1);
    git(&worktree, &["reset", "-q", "--hard", "HEAD~1"]);

    manage::delete_project(&mut f.app, &project.id).await.unwrap();
    assert_eq!(git(&project.path, &["branch", "--list", "import"]), "", "自己建的分支删掉");
    assert!(!f.app.root().join(format!("imports/{}.json", project.id)).exists());
    assert_eq!(f.look(&project.path).await.kind, Kind::Importable, "能重新导入");
}

// ---- 接入：放框架文件、起草、检查、合并 ----

/// 假架构师起草：把该写的都写好。
const DRAFT: &str = r##"
mkdir -p docs/技术设计
printf '# 范围\n\n目标用户与问题：卖书\n\n做：卖书\n\n不做：物流\n' > docs/范围.md
cat > docs/技术设计/总体设计.md <<'X'
# 总体设计

## 目标与约束
给读者用。

## 技术栈
| 项目 | 选型 | 版本 | 原因 |
|---|---|---|---|
| 语言 | Python | 3 | 未知（导入前已选定） |
| 集成测试 | 起真实进程 | - | 命令行程序 |

## 总体架构
一个进程。

| 部分 | 类型 | 技术 | 负责 | 依赖 |
|---|---|---|---|---|
| 程序 | 进程 | Python | 卖书 | — |

## 外部依赖
无
X
cat > docs/技术地图.md <<'X'
# 技术地图

| 模块 | 负责 | 不负责 | 允许依赖 |
|---|---|---|---|
| src | 卖书 | 物流 | — |

## 命令
python3 src/main.py
X
printf '# 业务地图\n\n## 功能\n- 卖书\n\n## 旧文档\n[老文档](老文档.md)\n' > docs/业务地图.md
cat > knowledge-map.json <<'X'
{"map": [{"name": "代码", "code": ["src/*", "test_shop.py"], "docs": ["docs/技术地图.md"]}], "ignore_code": [], "extra_code_extensions": [], "ignore": [], "budgets": {}, "external_prefixes": []}
X
until=$(date -v+20d +%F 2>/dev/null || date -d '+20 days' +%F)
cat > quality-gates.json <<X
{"gates": {
 "unit": {"status": "已接入", "command": "scripts/unit", "entry": "scripts/check", "count_pattern": "Ran (\\\\d+) test", "injection": "改坏断言后 scripts/check 失败"},
 "arch": {"status": "待定", "due": "以后"}, "guard": {"status": "待定", "due": "以后"}, "e2e": {"status": "待定", "due": "以后"}, "ci": {"status": "待定", "due": "以后"}},
 "skips": [{"path": "test_shop.py", "reason": "test_old_bug 接入前就失败", "owner": "提出人", "until": "$until"}],
 "protected": [], "test_paths": [], "skip_markers": [], "guard_ignore": []}
X
printf '#!/bin/sh\nset -eu\ncd "$(dirname "$0")/.."\npython3 -B -m unittest -v test_shop.Case.test_ok\n' > scripts/unit
chmod +x scripts/unit
cat > scripts/check <<'X'
#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
echo 原有的检查
python3 agent-playbook/scripts/guard.py
python3 agent-playbook/scripts/check_knowledge.py
python3 agent-playbook/scripts/check_gates.py
python3 agent-playbook/scripts/check_links.py
python3 agent-playbook/scripts/check_unit_gate.py
scripts/unit
X
mkdir -p src/dist; touch src/dist/a.js
grep -q core.md AGENTS.md || printf '\n先读 agent-playbook/core.md、docs/技术设计/总体设计.md 和 docs/接入记录.md。\n' >> AGENTS.md
"##;

impl Fixture {
    /// 走完基线的项目：有自己的入口文件、检查脚本、坏链接和一个本来就失败的测试。
    async fn measured(&mut self) -> Project {
        self.measured_with(true).await
    }

    /// `strict`：仓库有自己的提交检查，要求署名行。
    async fn measured_with(&mut self, strict: bool) -> Project {
        let dir = self.plain(&[
            ("README.md", "# 商店\n"),
            ("AGENTS.md", "# 商店\n\n不要改 src/pay。\n"),
            ("docs/老文档.md", "[早就没了](没有.md)\n构建产物 `src/dist/a.js`\n"),
            (".gitignore", "dist/\n"),
            ("test_shop.py", TESTS),
            ("scripts/check", "#!/bin/sh\nset -eu\ncd \"$(dirname \"$0\")/..\"\necho 原有的检查\n"),
        ]);
        std::os::unix::fs::symlink("AGENTS.md", dir.join("CLAUDE.md")).unwrap();
        std::fs::set_permissions(dir.join("scripts/check"), std::fs::Permissions::from_mode(0o755)).unwrap();
        commit(&dir, &[]);
        if strict {
            require_trailer(&dir);
        }
        let project = import::start(&mut self.app, &self.company.id, basics("商店", "卖东西", ""), &dir).await.unwrap();
        self.architect("", &[&report(&["README.md", "AGENTS.md", "CLAUDE.md", "docs/老文档.md"])]);
        import::survey(&mut self.app, &project, "", &Deny, &Quiet).await.unwrap();
        import::confirm(&mut self.app, &project, confirmation(COMMAND)).unwrap();
        import::baseline(&mut self.app, &project, &Quiet).await.unwrap();
        project
    }

    /// 起草时先跑 `first`（只在第一次），再写好全部文件。
    fn drafter(&self, first: &str, rest: &str) {
        let script = self.tmp.path().join("draft.sh");
        std::fs::write(&script, format!("n=$1\nif [ \"$n\" = 1 ]; then\n:\n{first}\nelse\n:\n{rest}\nfi\n")).unwrap();
        self.architect(&format!("sh '{}' $(wc -l < '{}' | tr -d ' ') >&2", script.display(), self.tmp.path().join("fake/messages").display()), &["写好了，做不做物流是推断。"]);
    }

    fn step(&self, project: &Project) -> import::State {
        self.app.import_state(&project.id).unwrap().unwrap()
    }
}

#[tokio::test]
async fn import_drafts_checks_waits_for_review_and_becomes_an_ordinary_project() {
    let mut f = Fixture::new();
    let project = f.measured().await;
    let main = git(&project.path, &["rev-parse", "main"]);
    assert!(import::accept(&mut f.app, &project, &Quiet).await.is_err(), "没起草不能合并");

    // 第一次越界改了代码：撤销并退回；第二次写好
    f.drafter("echo 'print(2)' > src/main.py", DRAFT);
    import::adopt(&mut f.app, &project, "", &Deny, &Quiet).await.unwrap();
    let messages = f.messages();
    assert_eq!(messages.len(), 2, "{:?}", f.step(&project).error);
    assert!(messages[0].contains("不是商店，是书店") && messages[0].contains("test_old_bug") && messages[0].contains("只能改这些文件"), "带上更正和基线");
    assert!(messages[0].contains("AssertionError"), "带上失败的输出");
    assert!(messages[1].contains("src/main.py") && messages[1].contains("已撤销"), "{}", messages[1]);
    let view = import::view(&f.app, &project).await.unwrap();
    assert_eq!(view.state.step, Step::Review);
    assert!(view.state.summary.matches("推断").count() == 2, "两轮的说明都留着");
    assert!(view.changes.framework > 10);
    let changed: Vec<(&str, &str)> = view.changes.files.iter().map(|c| (c.status.as_str(), c.path.as_str())).collect();
    assert!(changed.contains(&("M", "AGENTS.md")) && changed.contains(&("A", "links-baseline.json")), "{changed:?}");
    assert!(changed.contains(&("A", "knowledge-baseline.json")), "起草时有构建产物，也要记下指向它的失效路径：{changed:?}");
    assert!(!changed.iter().any(|(_, p)| ["CLAUDE.md", "README.md", "src/main.py", "test_shop.py", "docs/老文档.md"].contains(p)), "{changed:?}");
    assert!(view.changes.diff.contains("+scripts/unit") && !view.changes.diff.contains("agent-playbook/core.md b/"));
    assert_eq!((git(&project.path, &["rev-parse", "main"]), git(&project.path, &["status", "--porcelain"])), (main, String::new()), "合并前主分支不动");

    // 等人看的时候主分支有新提交：并进来重新检查后再合并
    commit(&project.path, &[("docs/新说明.md", "新的\n")]);
    import::accept(&mut f.app, &project, &Quiet).await.unwrap();
    let project = f.app.projects().unwrap().remove(0);
    assert!(!project.importing);
    assert!(!crewforge_studio::arch::view(&f.app, &project).await.unwrap().needs_scaffold, "工程本来就有，不用搭骨架");
    let history = import::history(&f.app, &project).unwrap().expect("合并后能回看");
    assert!(history.state.reviews.len() == 2 && history.state.summary.contains("推断") && !history.moved);
    let read = |p: &str| std::fs::read_to_string(project.path.join(p)).unwrap();
    assert!(read("AGENTS.md").contains("不要改 src/pay") && read("scripts/check").contains("原有的检查") && read("src/main.py") == "print(1)\n");
    let record = read("docs/接入记录.md");
    assert!(record.contains("- 做不做物流 → 不做") && record.contains("test_old_bug") && record.contains("| docs/老文档.md | 说明 |"), "{record}");
    assert!(project.path.join("docs/图/技术地图.svg").is_file() && project.path.join("docs/新说明.md").is_file());
    assert_eq!(git(&project.path, &["branch", "--list", "import"]), "");
    assert!(read(".githooks/commit-msg").contains("Co-Authored-By"), "仓库自己的提交检查保留，并且一路没有绕过");
    // 之后就是普通项目：能提需求，移除后也能直接登记回来
    flow::create_requirement(&project, "退款", "M", "能退款").await.unwrap();
    manage::delete_project(&mut f.app, &project.id).await.unwrap();
    let back = reconnect(&mut f.app, &f.company.id, basics("商店", "", ""), &project.path).await.unwrap();
    assert_eq!(back.id, project.id);
}

#[tokio::test]
async fn draft_that_breaks_the_rules_is_sent_back_and_can_be_abandoned() {
    let mut f = Fixture::new();
    let project = f.measured().await;
    // 一直删掉原有的约定、漏登记代码、自己写了坏链接
    let bad = format!("{DRAFT}\nprintf '# 换掉了\\nagent-playbook/core.md docs/技术设计/总体设计.md docs/接入记录.md\\n@AGENTS.md\\n@agent-playbook/core.md\\n' > AGENTS.md\nsed -i.bak 's/, \"test_shop.py\"//' knowledge-map.json; rm knowledge-map.json.bak\necho '[x](编的.md)' >> docs/范围.md");
    f.drafter(&bad, &bad);
    let error = import::adopt(&mut f.app, &project, "", &Deny, &Quiet).await.unwrap_err().to_string();
    for wanted in ["AGENTS.md 原来的", "不要改 src/pay", "没有登记这些代码：test_shop.py", "编的.md"] {
        assert!(error.contains(wanted), "缺 {wanted}：{error}");
    }
    let state = f.step(&project);
    assert_eq!((state.step, state.error.is_empty()), (Step::Draft, false));

    // 带意见接着做；这次测试命令真跑不过，也要退回
    let failing = format!("{DRAFT}\ngit checkout -q main -- AGENTS.md; printf '\\n先读 agent-playbook/core.md、docs/技术设计/总体设计.md 和 docs/接入记录.md。\\n' >> AGENTS.md\nsed -i.bak 's/test_ok/test_old_bug/' scripts/unit; rm scripts/unit.bak");
    let good = "sed -i.bak 's/test_old_bug/test_ok/' scripts/unit; rm scripts/unit.bak; chmod +x scripts/unit";
    f.drafter(&failing, good);
    import::adopt(&mut f.app, &project, "把原来的约定加回来", &Deny, &Quiet).await.unwrap();
    let messages = f.messages();
    assert!(messages[0].contains("把原来的约定加回来") && messages[0].contains("只能改这些文件"));
    assert!(messages.len() == 2 && messages[1].contains("--run unit 没通过"), "{messages:?}");

    // 主分支加了没登记的代码：合并前重查出来，不合并
    commit(&project.path, &[("lib/new.py", "x = 1\n")]);
    let head = git(&project.path, &["rev-parse", "main"]);
    let error = import::accept(&mut f.app, &project, &Quiet).await.unwrap_err().to_string();
    assert!(error.contains("lib/new.py"), "{error}");
    assert_eq!((git(&project.path, &["rev-parse", "main"]), f.step(&project).step), (head.clone(), Step::Review));
    // 再点一次同意：主分支已经并进来了，也不能跳过没通过的检查
    let error = import::accept(&mut f.app, &project, &Quiet).await.unwrap_err().to_string();
    assert!(error.contains("lib/new.py"), "{error}");
    assert_eq!((git(&project.path, &["rev-parse", "main"]), f.step(&project).base), (head.clone(), head), "没有合并；比较的起点是新的主分支");

    // 起草的内容是 Crewforge 自己的提交，放弃时可以删
    manage::delete_project(&mut f.app, &project.id).await.unwrap();
    assert_eq!(git(&project.path, &["branch", "--list", "import"]), "");
    assert_eq!(f.look(&project.path).await.kind, Kind::Importable);
}

#[tokio::test]
async fn existing_hooks_and_ignored_paths_are_respected() {
    let mut f = Fixture::new();
    let dir = f.plain(&[("README.md", "# 商店\n"), (".gitignore", "scripts/\n"), (".husky/pre-commit", "true\n")]);
    let project = import::start(&mut f.app, &f.company.id, basics("商店", "", ""), &dir).await.unwrap();
    f.architect("", &[&report(&["README.md"])]);
    import::survey(&mut f.app, &project, "", &Deny, &Quiet).await.unwrap();
    import::confirm(&mut f.app, &project, Confirmation { timeout_minutes: 1, ..Default::default() }).unwrap();
    import::baseline(&mut f.app, &project, &Quiet).await.unwrap();
    assert_eq!(import::view(&f.app, &project).await.unwrap().verdict, Some(Verdict::NoTests));
    let error = import::adopt(&mut f.app, &project, "", &Deny, &Quiet).await.unwrap_err().to_string();
    assert!(error.contains(".gitignore") && error.contains("scripts/check"), "{error}");
    assert_eq!(f.messages().len(), 1, "还没花额度就停下");
    let state = f.step(&project);
    assert!(!state.own_hook && !state.placed, "有 husky 就不放框架的 hook");
}

// ---- 开发和测试的独立核对 ----

/// 独立性靠机制保证：先看的版本里没有草稿，对照的版本里没有架构师的报告；互相看不到意见，也看不到架构师的理由。
#[tokio::test]
async fn reviewers_judge_the_code_before_they_see_the_draft_or_each_other() {
    let mut f = Fixture::new();
    let project = f.measured_with(false).await;
    f.drafter(DRAFT, "true");
    f.reviewers("有问题\n1. 开发的意见", "核对通过", "仍有问题\n1. 没解决");
    import::adopt(&mut f.app, &project, "", &Deny, &Quiet).await.unwrap();
    assert_eq!(f.reviews(), [
        "开发 独立 草稿无 记录无 新",
        "开发 对照 草稿有 记录无 续",
        "测试 独立 草稿无 记录无 新",
        "测试 对照 草稿有 记录无 续",
        "开发 再看 草稿有 记录无 续",
    ], "没提意见的不用再看");
    // 意见交给架构师；核对的角色收到的话里没有别人的意见、架构师的报告和回复
    let architect = f.messages();
    assert!(architect.len() == 2 && architect[1].contains("开发的意见") && architect[1].contains("不采纳"), "{architect:?}");
    let seen = std::fs::read_to_string(f.tmp.path().join("reviews.messages")).unwrap();
    for hidden in ["开发的意见", "一个商店", "写好了，做不做物流是推断"] {
        assert!(!seen.contains(hidden), "核对的角色不该看到：{hidden}");
    }
    assert!(seen.contains("不是商店，是书店") && seen.contains("test_old_bug"), "人的更正和失败的测试要给");

    let view = import::view(&f.app, &project).await.unwrap();
    let state = &view.state;
    assert_eq!(state.step, Step::Review, "有分歧也停下给人定，不自己拦死");
    let (dev, tester) = (&state.reviews[0], &state.reviews[1]);
    assert!(!dev.ok && dev.answered && !dev.settled && dev.recheck.contains("没解决") && dev.own == "自己的结论", "{dev:?}");
    assert!(tester.ok && !tester.answered && tester.recheck.is_empty(), "{tester:?}");
    assert!(!state.response.is_empty() && state.summary.contains("推断"));
    assert_eq!(view.same_model, ["架构师、开发、测试用的是同一个模型（claude）"], "都没指定模型时提醒");
    let check = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&project.path, "importcheck");
    assert!(!check.exists(), "核对用的工作区用完就删");
    assert!(!view.changes.files.iter().any(|c| c.status == "D"), "核对时拿掉的接入记录不影响接入分支");

    // 按人的意见再改：核对过的不重来，但说明改动部分没再核对
    import::adopt(&mut f.app, &project, "补一句", &Deny, &Quiet).await.unwrap();
    assert_eq!(f.reviews().len(), 5);
    assert!(f.step(&project).revised);
    import::accept(&mut f.app, &project, &Quiet).await.unwrap();
    assert_eq!(git(&project.path, &["branch", "--list", "import*"]), "");
    assert_eq!(git(&project.path, &["config", "core.hooksPath"]), ".githooks", "仓库没有自己的提交检查时，合并后启用框架的");
}

#[tokio::test]
async fn a_reviewer_that_cannot_run_is_reported_and_retried() {
    let mut f = Fixture::new();
    let project = f.measured().await;
    f.drafter(DRAFT, "true");
    let good = std::fs::read_to_string(f.app.root().join("roles.toml")).unwrap();
    std::fs::write(f.app.root().join("roles.toml"), good.replacen("[tester]\nprogram = \"", "[tester]\nprogram = \"/没有", 1)).unwrap();
    import::adopt(&mut f.app, &project, "", &Deny, &Quiet).await.unwrap();
    let state = f.step(&project);
    assert_eq!(state.step, Step::Review, "核对不成不挡住导入");
    assert!(state.reviews[0].ok && !state.reviews[1].error.is_empty() && !state.reviews[1].ok, "{:?}", state.reviews);

    std::fs::write(f.app.root().join("roles.toml"), good).unwrap();
    let drafts = f.messages().len();
    import::adopt(&mut f.app, &project, "", &Deny, &Quiet).await.unwrap();
    let state = f.step(&project);
    assert!(state.reviews.iter().all(|r| r.ok && r.error.is_empty()), "只补没核对成的：{:?}", state.reviews);
    assert_eq!(f.messages().len(), drafts, "没有新意见就不重新起草");
    manage::delete_project(&mut f.app, &project.id).await.unwrap();
    assert_eq!(git(&project.path, &["branch", "--list", "import*"]), "");
}

/// 仓库自己的提交检查拦下了起草的内容：原因退给架构师改，不停下，也不绕过。
#[tokio::test]
async fn a_draft_refused_by_the_repositorys_own_hook_is_sent_back() {
    let mut f = Fixture::new();
    let project = f.measured().await;
    // 装一个限制入口文件的检查，并让导入从这个提交开始
    let hook = project.path.join(".githooks/commit-msg");
    let old = std::fs::read_to_string(&hook).unwrap();
    std::fs::write(&hook, old + "if grep -q 啰嗦 AGENTS.md; then echo '入口文件太长' >&2; exit 1; fi\n").unwrap();
    git(&project.path, &["commit", "-q", "--no-verify", "-am", "限制入口文件"]);
    f.architect("", &[&report(&["README.md", "AGENTS.md", "CLAUDE.md", "docs/老文档.md"])]);
    import::survey(&mut f.app, &project, "", &Deny, &Quiet).await.unwrap();
    import::confirm(&mut f.app, &project, confirmation(COMMAND)).unwrap();
    import::baseline(&mut f.app, &project, &Quiet).await.unwrap();

    f.drafter(&format!("{DRAFT}\necho 啰嗦 >> AGENTS.md"), "sed -i.bak '/啰嗦/d' AGENTS.md; rm AGENTS.md.bak");
    import::adopt(&mut f.app, &project, "", &Deny, &Quiet).await.unwrap();
    let messages = f.messages();
    assert!(messages.len() == 2 && messages[1].contains("入口文件太长"), "{messages:?}");
    assert_eq!(f.step(&project).step, Step::Review);
}

/// 环境没准备好（Docker 没开）：第一次就停下说明，不退给架构师白跑；准备好后直接重新检查，不再调用模型。
#[tokio::test]
async fn a_service_that_is_not_running_stops_at_once_and_rechecks_without_the_model() {
    let mut f = Fixture::new();
    let project = f.measured().await;
    let ready = f.tmp.path().join("docker-ready");
    f.drafter(&format!("{DRAFT}\nsed -i.bak 's#^python3 -B#[ -f \"{}\" ] || {{ echo \"Cannot connect to the Docker daemon at unix:///x. Is the docker daemon running?\"; exit 1; }}\\npython3 -B#' scripts/unit; rm scripts/unit.bak; perl -pi -e 's/\\\\n/\\n/' scripts/unit; chmod +x scripts/unit", ready.display()), "true");
    let error = import::adopt(&mut f.app, &project, "", &Deny, &Quiet).await.unwrap_err().to_string();
    assert!(error.contains("缺正在运行的 Docker") && error.contains("重新检查"), "{error}");
    assert_eq!(f.messages().len(), 1, "不退给架构师");
    let state = f.step(&project);
    assert!(state.step == Step::Draft && state.summary.contains("写好了"), "说明留着：{state:?}");

    std::fs::write(&ready, "").unwrap();
    import::adopt(&mut f.app, &project, "", &Deny, &Quiet).await.unwrap();
    assert_eq!(f.messages().len(), 1, "重新检查通过，没有再调用架构师");
    let state = f.step(&project);
    assert!(state.step == Step::Review && state.summary.contains("写好了") && state.reviews.len() == 2, "{state:?}");
}

/// 认不出的环境问题：架构师看过原因后没改文件，就停下给人看它的说明，不反复退回。
#[tokio::test]
async fn an_architect_that_has_nothing_to_change_is_not_asked_again() {
    let mut f = Fixture::new();
    let project = f.measured().await;
    f.drafter(&format!("{DRAFT}\nprintf '#!/bin/sh\\nset -eu\\necho 连不上数据库\\nexit 1\\n' > scripts/unit; chmod +x scripts/unit"), "true");
    let error = import::adopt(&mut f.app, &project, "", &Deny, &Quiet).await.unwrap_err().to_string();
    assert_eq!(f.messages().len(), 2, "{error}");
    assert!(error.contains("没有改文件") && error.contains("写好了") && error.contains("连不上数据库"), "{error}");
}

/// 用例页：导入的项目列出还没迁的用例文档，迁完自动消失；新项目没有。
#[tokio::test]
async fn imported_projects_list_case_documents_until_they_are_migrated() {
    use crewforge_studio::cases;
    let mut f = Fixture::new();
    let old = "docs/测试/用例/03-撮合规则.md";
    let table = "# 撮合\n\n| 编号 | 标题 |\n|---|---|\n| MA-01 | 时间优先 |\n| MA-02 | 价格优先 |\n";
    let fresh = f.project();
    commit(&fresh.path, &[(old, table)]);
    assert!(cases::view(&f.app, &fresh).unwrap().legacy.is_empty(), "不是导入的不列");

    let dir = f.plain(&[(old, table), ("docs/测试/用例/README.md", "说明，见 MA-01\n")]);
    let project = import::start(&mut f.app, &f.company.id, basics("老项目", "", ""), &dir).await.unwrap();
    let project = f.app.finish_import(&project.id).unwrap();
    let found = cases::view(&f.app, &project).unwrap().legacy;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!((found[0].name.as_str(), found[0].count, found[0].first.as_str(), found[0].last.as_str(), found[0].requirement.as_str()), ("撮合规则", 2, "MA-01", "MA-02", ""));

    let made = flow::create_requirement(&project, "迁移用例：撮合规则", "M", &format!("把 {old} 里的 2 条用例迁到 docs/用例/撮合规则.md")).await.unwrap();
    assert_eq!(cases::view(&f.app, &project).unwrap().legacy[0].requirement, made.id, "已经在迁的指过去，不重复建");
    commit(&dir, &[(old, "已迁到 [撮合规则](../../用例/撮合规则.md)\n")]);
    // 迁移需求自己的设计里有编号对照表：不是没迁的用例。导入前就有的旧设计文档照样看
    let design = format!("docs/设计/{}-迁移用例：撮合规则.md", made.id);
    commit(&dir, &[(&design, table)]);
    assert!(cases::view(&f.app, &project).unwrap().legacy.is_empty(), "需求的设计不是用例");
    commit(&dir, &[("docs/设计/旧测试用例.md", table)]);
    let found = cases::view(&f.app, &project).unwrap().legacy;
    assert_eq!(found.iter().map(|l| l.path.as_str()).collect::<Vec<_>>(), ["docs/设计/旧测试用例.md"]);
    commit(&dir, &[("docs/设计/旧测试用例.md", "已迁\n")]);
    assert!(cases::view(&f.app, &project).unwrap().legacy.is_empty());
}

/// 真实仓库里能找到哪些用例文档，只看不写（用法同 real_repository_preflight，要先导入过）。
#[tokio::test]
#[ignore = "要用 CREWFORGE_TRY_REPO 指定已导入的仓库"]
async fn real_repository_legacy_cases() {
    let app = AppData::open(AppData::default_root().unwrap()).unwrap();
    let path = std::env::var("CREWFORGE_TRY_REPO").unwrap();
    let project = app.projects().unwrap().into_iter().find(|p| p.path == Path::new(&path)).expect("没有登记这个项目");
    for l in crewforge_studio::cases::view(&app, &project).unwrap().legacy {
        println!("{l:?}");
    }
}
