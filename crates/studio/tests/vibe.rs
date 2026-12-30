//! 第 5 步：对话里的小改动检查通过就合并；产出没处理、高风险、超范围时被拦并能转成需求。
//! 假 CLI；git、python、项目检查用真的。

mod running;

use crewforge_engine::provider::claude::{AgentEvent, ApprovalRequest, Decision};
use crewforge_store::app::{AppData, Project};
use crewforge_studio::flow::{self, Observer};
use crewforge_studio::role::Role;
use crewforge_studio::session::Approver;
use crewforge_studio::vibe;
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
    /// 正在说的对话；空是下一句开新的
    chat: String,
    /// 说给谁
    role: Role,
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

fn commit(dir: &Path, title: &str) {
    git(dir, &["add", "-A"]);
    git(dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--no-verify", "-m", title]);
}

const COMMAND: &str = "python3 -B -m unittest discover -s tests";
/// 登记过的代码，附带它的测试
const CHANGE: &str = "mkdir -p src; printf 'def f():\\n    return 1\\n' > src/a.py";
/// 没登记对应文档的代码
const UNMAPPED: &str = "mkdir -p lib; echo 'x = 1' > lib/b.py";

/// 接好单元测试门禁的项目。
fn fixture(wired: bool) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = AppData::open(tmp.path().join("data")).unwrap();
    let company = app.create_company("公司", "").unwrap();
    let project = app.create_project(&company.id, "商店", "算退款", &tmp.path().join("shop")).unwrap();
    require_trailer(&project.path);
    let dir = &project.path;
    if wired {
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
        write(dir, "tests/test_smoke.py", "import unittest\n\n\nclass Smoke(unittest.TestCase):\n    def test_ok(self):\n        pass\n");
        commit(dir, "接好检查");
    }
    Fixture { chat: String::new(), role: Role::Developer, tmp, app, project }
}

impl Fixture {
    /// developer 是每次执行时跑的 shell；reply 是它的回复。
    fn fake(&self, developer: &str, reply: &str) {
        let t = self.tmp.path().display();
        let script = format!(
            "#!/bin/sh\nT='{t}'\nread -r line\necho '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"x\"}}'\n\
             {developer}\n\
             echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"{reply}\",\"usage\":{{}}}}'\n"
        );
        let path = self.tmp.path().join("fake");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let toml: String = Role::ALL.iter().map(|r| format!("[{}]\nprogram = \"{}\"\n", r.key(), path.display())).collect();
        std::fs::write(self.app.root().join("roles.toml"), toml).unwrap();
    }

    async fn send(&mut self, message: &str) -> anyhow::Result<()> {
        if self.chat.is_empty() {
            vibe::check_send(&self.app, &self.project, "", "")?;
            self.chat = vibe::create(&mut self.app, &self.project, "")?;
        }
        vibe::send(&mut self.app, &self.project, &self.chat, self.role, message, &Deny, &Quiet).await
    }

    /// 点 bug 的“修复”：新开一条对话去修。
    async fn fix_bug(&mut self, bug: &str) -> anyhow::Result<()> {
        vibe::check_fix_bug(&self.app, &self.project, bug)?;
        self.chat = vibe::create(&mut self.app, &self.project, "")?;
        vibe::fix_bug(&mut self.app, &self.project, &self.chat, bug, &Deny, &Quiet).await
    }

    /// 结束对话；下一句开新的。
    async fn close(&mut self) {
        vibe::close(&mut self.app, &self.project, &self.chat).await.unwrap();
        self.chat.clear();
    }

    fn view(&self) -> vibe::View {
        vibe::view(&self.app, &self.project, &self.chat, "").unwrap()
    }

    fn developer(&self) -> vibe::RoleUse {
        self.view().roles.into_iter().find(|r| r.key == "developer").unwrap()
    }

    fn main_has(&self, path: &str) -> bool {
        self.project.path.join(path).is_file()
    }

    fn runs(&self) -> usize {
        self.app.events().unwrap().events.iter().filter(|e| e.kind == "run_started").count()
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
async fn small_change_is_checked_and_merged_and_the_chat_continues() {
    let mut f = fixture(true);
    f.fake(CHANGE, "改好了");
    f.send("加一个函数").await.unwrap();
    let view = f.view();
    assert_eq!((view.id.as_str(), view.status.as_str(), view.error.as_str()), ("v1", vibe::OPEN, ""));
    assert!(f.main_has("src/a.py"));
    assert_eq!(view.messages.iter().map(|m| m.from.as_str()).collect::<Vec<_>>(), ["人", "开发", "系统"]);

    f.fake("echo '# 说明' >> src/a.py", "又改了");
    f.send("加个注释").await.unwrap();
    assert_eq!(f.view().id, "v1");
    assert!(std::fs::read_to_string(f.project.path.join("src/a.py")).unwrap().contains("# 说明"));
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]), "");

    // 只是问答，没有改动
    f.fake("true", "它返回 1");
    f.send("这个函数返回什么").await.unwrap();
    assert_eq!(f.view().status, vibe::OPEN);
}

/// 几条对话各聊各的，随时切回去；结束过的再说一句就接着聊。
#[tokio::test]
async fn chats_are_independent_and_an_ended_one_can_be_picked_up_again() {
    let mut f = fixture(true);
    f.fake("true", "好");
    f.send("第一件事").await.unwrap();
    let first = std::mem::take(&mut f.chat);
    f.send("第二件事").await.unwrap();
    let second = f.chat.clone();
    assert_ne!(first, second);
    let titles = |f: &Fixture| vibe::list(&f.app, &f.project).unwrap().into_iter().map(|c| c.title).collect::<Vec<_>>();
    assert_eq!(titles(&f), ["第二件事", "第一件事"], "最近说过话的在前");

    f.chat = first.clone();
    f.send("接着第一件事").await.unwrap();
    assert_eq!(f.view().messages.iter().filter(|m| m.from == "人").map(|m| m.text.as_str()).collect::<Vec<_>>(), ["第一件事", "接着第一件事"]);
    assert_eq!(titles(&f), ["第一件事", "第二件事"]);

    f.close().await;
    assert!(vibe::list(&f.app, &f.project).unwrap().iter().find(|c| c.id == first).unwrap().closed);
    f.chat = first.clone();
    f.send("又想起来一点").await.unwrap();
    assert!(!vibe::list(&f.app, &f.project).unwrap().iter().any(|c| c.closed));
    // 接着的是原来的会话
    let resumed = f.app.events().unwrap().events.into_iter().rev().find(|e| e.kind == "run_started").unwrap();
    assert!(resumed.data["target"] == first.as_str() && resumed.data["resumed"] == true);

    // 开了没说话的不列出来，编号也不会重复
    let empty = vibe::create(&mut f.app, &f.project, "").unwrap();
    assert_eq!(empty, "v3");
    assert_eq!(titles(&f).len(), 2);
    assert_eq!(vibe::create(&mut f.app, &f.project, "").unwrap(), "v4");
    assert!(vibe::create(&mut f.app, &f.project, "099").is_err(), "没有这个需求");
}

/// 归档只是收起来，再说一句就回来；删除连记录、工作区和分支一起清掉，合并过的代码留着，编号不再用。
#[tokio::test]
async fn chats_can_be_archived_and_deleted() {
    use crewforge_studio::{sessions, transcript};
    let mut f = fixture(true);
    f.fake(CHANGE, "改好了");
    f.send("加一个函数").await.unwrap();
    let chat = f.chat.clone();
    let archived = |f: &Fixture| vibe::list(&f.app, &f.project).unwrap()[0].archived;
    vibe::archive(&mut f.app, &f.project, &chat, true).await.unwrap();
    assert!(archived(&f));
    vibe::archive(&mut f.app, &f.project, &chat, false).await.unwrap();
    assert!(!archived(&f));
    vibe::archive(&mut f.app, &f.project, &chat, true).await.unwrap();
    f.fake("mkdir -p docs/用例; printf '# 甲\\n' > docs/用例/甲.md", "加了用例");
    f.send("再来一句").await.unwrap();
    assert!(!archived(&f), "接着聊就放回列表");
    assert_eq!(f.view().status, vibe::REVIEW);

    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, &chat);
    assert!(worktree.exists());
    vibe::delete(&mut f.app, &f.project, &chat).await.unwrap();
    assert!(vibe::list(&f.app, &f.project).unwrap().is_empty() && !worktree.exists());
    assert!(!git(&f.project.path, &["branch"]).contains("vibe"));
    assert!(transcript::read(f.app.root(), &f.project.id, &chat, 10).unwrap().is_empty());
    assert!(sessions::list(&f.app, &f.project, &[]).unwrap().is_empty());
    assert!(f.main_has("src/a.py") && !f.main_has("docs/用例/甲.md"), "合并过的留着，没合并的没了");
    assert!(f.send("还在吗").await.is_err());
    assert!(vibe::delete(&mut f.app, &f.project, &chat).await.is_err());
    assert_eq!(vibe::create(&mut f.app, &f.project, "").unwrap(), "v2");

    // 需求：没结束的不能归档，流程会话不能删
    let id = flow::create_requirement(&f.project, "退款", "M", "可以退款").await.unwrap().id;
    assert!(vibe::archive(&mut f.app, &f.project, &id, true).await.is_err());
    assert!(vibe::delete(&mut f.app, &f.project, &id).await.is_err());
}

/// 丢弃过的对话接着聊：没合并的改动不会跟着新的话混进主分支，另存在分支里。
#[tokio::test]
async fn discarded_changes_do_not_come_back() {
    let mut f = fixture(true);
    f.fake(&format!("{CHANGE}; mkdir -p docs/用例; printf '# 甲\\n' > docs/用例/甲.md"), "改好了");
    f.send("加一条用例").await.unwrap();
    assert_eq!(f.view().status, vibe::REVIEW, "{}", f.view().reason);
    let chat = f.chat.clone();
    f.close().await;
    f.chat = chat;
    assert_eq!(f.view().status, vibe::OPEN);
    f.fake("mkdir -p src; echo 'y = 1' > src/c.py", "好了");
    f.send("换个做法").await.unwrap();
    assert!(f.main_has("src/c.py"), "{} {}", f.view().reason, f.view().error);
    assert!(!f.main_has("src/a.py") && !f.main_has("docs/用例/甲.md"));
    assert!(git(&f.project.path, &["branch"]).contains("丢弃"));
}

#[tokio::test]
async fn merged_waivers_are_not_listed_again() {
    let mut f = fixture(true);
    f.fake(CHANGE, "文档无需更新（代码）：测试夹具里的第一条");
    f.send("加一个函数").await.unwrap();
    assert_eq!(f.view().waivers.len(), 1, "刚合并的这次仍然列出");

    f.fake("echo '# 说明' >> src/a.py", "改好了");
    f.send("加个注释").await.unwrap();
    assert!(f.view().waivers.is_empty(), "{:?}", f.view().waivers);
}

#[tokio::test]
async fn unhandled_docs_block_the_merge() {
    let mut f = fixture(true);
    f.fake(UNMAPPED, "完成");
    f.send("加个脚本").await.unwrap();
    let view = f.view();
    assert_eq!(view.status, vibe::ESCALATE);
    assert!(view.reason.contains("连续 2 次没通过") && view.reason.contains("lib/b.py"), "{}", view.reason);
    assert!(!f.main_has("lib/b.py"));
    assert_eq!(f.runs(), 2);
    assert!(f.send("再试试").await.is_err(), "需升级时不能继续对话");

    // 丢弃后开新对话；它的产品服务和浏览器数据一起清掉
    let service = running::start(f.app.root(), &f.project.path, &view.id, 41932).await;
    f.close().await;
    service.assert_stopped();
    assert_eq!(f.view().id, "");
    // 第一次没过、第二次改对了，照常合并
    f.fake(&format!("if [ -e \"$T/second\" ]; then rm -rf lib; {CHANGE}; else touch \"$T/second\"; {UNMAPPED}; fi"), "完成");
    f.send("再来").await.unwrap();
    let view = f.view();
    assert_eq!((view.id.as_str(), view.status.as_str()), ("v2", vibe::OPEN), "{}", view.reason);
    assert!(f.main_has("src/a.py") && !f.main_has("lib/b.py"));
}

#[tokio::test]
async fn high_risk_paths_only_go_through_a_requirement() {
    let mut f = fixture(true);
    let gates = std::fs::read_to_string(f.project.path.join("quality-gates.json")).unwrap();
    assert!(gates.contains("\"protected\": []"), "{gates}");
    write(&f.project.path, "quality-gates.json", &gates.replace("\"protected\": []", "\"protected\": [\"src/pay*\"]"));
    commit(&f.project.path, "登记高风险路径");

    f.fake("mkdir -p src; echo 'x = 1' > src/pay.py", "完成");
    f.send("改一下支付\n## 目标").await.unwrap();
    let view = f.view();
    assert_eq!(view.status, vibe::ESCALATE);
    assert!(view.reason.contains("高风险路径：src/pay.py"), "{}", view.reason);
    assert!(!f.main_has("src/pay.py"));
    assert!(vibe::accept(&mut f.app, &f.project, &f.chat, &Quiet).await.is_err());

    let service = running::start(f.app.root(), &f.project.path, &view.id, 41933).await;
    let summary = vibe::convert(&mut f.app, &f.project, &f.chat, "支付调整").await.unwrap();
    service.assert_stopped();
    assert_eq!((summary.level.as_str(), summary.status.as_str()), ("高风险", "设计"));
    let requirement = flow::view(&f.app, &f.project, &summary.id).unwrap().requirement.content;
    assert!(requirement.contains("- 改一下支付 ## 目标") && requirement.contains("vibe/1"), "{requirement}");
    assert!(!f.main_has("src/pay.py"), "对话里的代码不带过去");
    assert!(vibe::list(&f.app, &f.project).unwrap()[0].closed);
    assert_eq!(f.view().status, vibe::OPEN);
}

#[tokio::test]
async fn changed_cases_wait_for_a_look() {
    let mut f = fixture(true);
    let case = "mkdir -p docs/用例; printf '# 退款\\n\\n## C-退款-001 可退款\\n类型：单元　验证：人工　需求：001\\n\\n应当允许。\\n' > docs/用例/退款.md";
    f.fake(&format!("{CHANGE}; {case}"), "完成");
    f.send("放宽退款").await.unwrap();
    let view = f.view();
    assert_eq!(view.status, vibe::REVIEW, "{} {}", view.reason, view.error);
    assert_eq!(view.cases, ["docs/用例/退款.md"]);
    assert!(!f.main_has("src/a.py"));

    vibe::accept(&mut f.app, &f.project, &f.chat, &Quiet).await.unwrap();
    assert_eq!(f.view().status, vibe::OPEN);
    assert!(f.main_has("src/a.py") && f.main_has("docs/用例/退款.md"));
}

#[tokio::test]
async fn the_developer_can_say_it_is_too_big() {
    let mut f = fixture(true);
    f.fake("true", "需要转 spec：要改接口");
    f.send("换一套接口").await.unwrap();
    let view = f.view();
    assert_eq!(view.status, vibe::ESCALATE);
    assert!(view.reason.ends_with("要改接口"), "{}", view.reason);
}

#[tokio::test]
async fn needs_a_test_command_first() {
    let mut f = fixture(false);
    f.fake(CHANGE, "完成");
    assert!(!f.view().ready);
    assert!(f.send("改").await.is_err());
    assert_eq!((f.view().id.as_str(), f.runs()), ("", 0));
}

#[tokio::test]
async fn fixing_a_bug_hands_it_to_the_developer_and_moves_its_status() {
    use crewforge_studio::bugs;
    let mut f = fixture(true);
    let dir = f.project.path.clone();
    write(&dir, "docs/用例/退款.md", "# 退款\n\n## C-退款-001 页面上退款\n类型：集成　验证：自动　需求：001\n\n点退款按钮后看到已退款。\n");
    write(&dir, "docs/bug/B001-退款没反应.md", "# B001 退款没反应\n用例：C-退款-001\n状态：未修复\n\n## 现象\n\n点了退款按钮没反应\n");
    write(&dir, "docs/bug/B002-金额不对.md", "# B002 金额不对\n用例：C-退款-001\n状态：未修复\n\n## 现象\n\n金额少了一分\n");
    commit(&dir, "用例和 bug");
    let shop = f.project.clone();
    let status = |id: &str| bugs::view(&shop).unwrap().into_iter().find(|b| b.id == id).unwrap().status;

    // 修复：交给开发，带着用例原文和现象；检查通过合并后是待验证
    let prompt = f.tmp.path().join("prompt");
    f.fake(&format!("printf '%s' \"$line\" > '{}'; {CHANGE}", prompt.display()), "改好了");
    f.fix_bug("B001").await.unwrap();
    let sent = std::fs::read_to_string(&prompt).unwrap();
    assert!(sent.contains("修复 B001") && sent.contains("点退款按钮后看到已退款") && sent.contains("点了退款按钮没反应"), "{sent}");
    assert!(f.main_has("src/a.py"), "检查通过照常合并");
    assert_eq!(status("B001"), bugs::VERIFY);
    assert!(std::fs::read_to_string(dir.join("docs/bug/B001-退款没反应.md")).unwrap().contains("修改已合并"));
    assert!(f.fix_bug("B001").await.is_err(), "待验证的不能再交");
    f.close().await;
    assert_eq!(status("B001"), bugs::VERIFY, "合并过的，关对话不退回");

    // 另一个：开发没改好、对话被关掉，退回未修复
    f.fake(UNMAPPED, "完成");
    f.fix_bug("B002").await.unwrap();
    assert_eq!(status("B002"), bugs::FIXING);
    let fix = bugs::view_in(&f.app, &f.project, &[]).unwrap().into_iter().find(|b| b.id == "B002").unwrap().fix.unwrap();
    assert!(fix.state == "changed" && !fix.answer.is_empty(), "改了但没合并：{fix:?}");
    f.close().await;
    assert_eq!(status("B002"), bugs::OPEN);

    // 人手动关闭
    bugs::close(&f.project, "B002").await.unwrap();
    assert_eq!(status("B002"), bugs::CLOSED);
    assert_eq!(bugs::view(&f.project).unwrap().last().unwrap().id, "B002", "关了的排在后面");
    assert_eq!(git(&dir, &["status", "--porcelain"]), "", "bug 的状态改动都提交了");
}

/// 开发看完认为不用改：不能一直显示“修复中”，要写明它怎么说；能退回再交；会话列表写明在修哪个 bug。
#[tokio::test]
async fn a_bug_the_developer_left_alone_says_so() {
    use crewforge_studio::{bugs, sessions};
    let mut f = fixture(true);
    let dir = f.project.path.clone();
    write(&dir, "docs/bug/B001-误报.md", "# B001 误报\n用例：C-退款-001\n状态：未修复\n\n## 现象\n\n其实没问题\n");
    commit(&dir, "bug");
    let fix = |f: &Fixture, running: &[String]| bugs::view_in(&f.app, &f.project, running).unwrap()[0].fix.clone();
    assert!(fix(&f, &[]).is_none(), "没交出去的没有");
    f.fake("true", "实现和用例一致，不用改");
    f.fix_bug("B001").await.unwrap();
    let found = fix(&f, &[]).unwrap();
    assert_eq!((found.chat.as_str(), found.state.as_str(), found.answer.as_str()), ("v1", "unchanged", "实现和用例一致，不用改"));
    assert_eq!(fix(&f, &["v1".to_string()]).unwrap().state, "working");
    let session = |f: &Fixture| sessions::list(&f.app, &f.project, &[]).unwrap().into_iter().find(|s| s.kind == "对话").unwrap();
    assert_eq!(session(&f).bug, "B001");

    bugs::reopen(&f.project, "B001").await.unwrap();
    assert_eq!(bugs::view(&f.project).unwrap()[0].status, bugs::OPEN);
    assert!(bugs::reopen(&f.project, "B001").await.is_err());
    assert_eq!(git(&dir, &["status", "--porcelain"]), "");
    f.send("顺便看看别的").await.unwrap();
    assert_eq!(session(&f).bug, "", "之后说的是别的事");

    // 再交一次，执行出错：写明停下了和原因
    f.fake("exit 1", "");
    f.fix_bug("B001").await.unwrap_err();
    let found = fix(&f, &[]).unwrap();
    assert!(found.state == "stopped" && !found.answer.is_empty(), "{found:?}");
}

#[tokio::test]
async fn a_bug_whose_fix_is_too_big_goes_on_with_the_requirement() {
    use crewforge_studio::bugs;
    let mut f = fixture(true);
    let dir = f.project.path.clone();
    write(&dir, "docs/用例/退款.md", "# 退款\n\n## C-退款-001 页面上退款\n类型：集成　验证：自动　需求：001\n\n点退款按钮后看到已退款。\n");
    write(&dir, "docs/bug/B001-退款没反应.md", "# B001 退款没反应\n用例：C-退款-001\n状态：未修复\n\n## 现象\n\n点了退款按钮没反应\n");
    write(&dir, "docs/bug/B002-金额不对.md", "# B002 金额不对\n用例：C-退款-001\n状态：未修复\n\n## 现象\n\n金额少了一分\n");
    commit(&dir, "用例和 bug");
    let shop = f.project.clone();
    let status = |id: &str| bugs::view(&shop).unwrap().into_iter().find(|b| b.id == id).unwrap().status;

    f.fake("true", "需要转 spec：用例本身走不通");
    f.fix_bug("B001").await.unwrap();
    assert_eq!(f.view().status, vibe::ESCALATE);

    // 转成需求：需求里写着要修的 bug；bug 仍是修复中，记下由哪个需求接着修
    let summary = vibe::convert(&mut f.app, &f.project, &f.chat, "退款走不通").await.unwrap();
    let requirement = flow::view(&f.app, &f.project, &summary.id).unwrap().requirement.content;
    assert!(requirement.contains("B001 退款没反应（用例 C-退款-001）"), "{requirement}");
    assert_eq!(status("B001"), bugs::FIXING);
    assert!(std::fs::read_to_string(dir.join("docs/bug/B001-退款没反应.md")).unwrap().contains(&format!("对话转成需求 {}", summary.id)));
    assert_eq!(git(&dir, &["status", "--porcelain"]), "");
}

/// 发不出去、交不了的情况在开始后台执行之前就能查出来：宿主先调这两个检查，错误直接报给点按钮的那一页，不会“点了没反应”。
#[tokio::test]
async fn refusals_are_known_before_anything_runs() {
    use crewforge_studio::bugs;
    // 没接单元测试命令
    let f = fixture(false);
    let err = vibe::check_send(&f.app, &f.project, "", "").unwrap_err().to_string();
    assert!(err.contains("单元测试命令"), "{err}");
    assert!(vibe::check_fix_bug(&f.app, &f.project, "B001").unwrap_err().to_string().contains("单元测试命令"));

    let mut f = fixture(true);
    let dir = f.project.path.clone();
    write(&dir, "docs/bug/B001-退款没反应.md", "# B001 退款没反应\n用例：C-退款-001\n状态：待验证\n\n## 现象\n\n没反应\n");
    write(&dir, "docs/bug/B002-金额不对.md", "# B002 金额不对\n用例：C-退款-001\n状态：未修复\n\n## 现象\n\n少一分\n");
    commit(&dir, "bug");
    vibe::check_send(&f.app, &f.project, "", "").unwrap();
    vibe::check_fix_bug(&f.app, &f.project, "B002").unwrap();
    let err = vibe::check_fix_bug(&f.app, &f.project, "B001").unwrap_err().to_string();
    assert!(err.contains("只有未修复的才能交给开发"), "{err}");
    assert!(vibe::check_fix_bug(&f.app, &f.project, "B009").is_err(), "没有这个 bug");

    // 对话需升级之后：这条对话发话先拦下，不调用开发
    f.fake("true", "需要转 spec：太大");
    f.send("改退款").await.unwrap();
    assert_eq!(f.view().status, vibe::ESCALATE);
    let runs = f.runs();
    assert!(vibe::check_send(&f.app, &f.project, &f.chat, "").unwrap_err().to_string().contains("需升级"));
    assert!(f.send("再说一句").await.is_err());
    assert_eq!(f.runs(), runs);
    // 修 bug 是新开一条对话，不受这一条影响
    f.fake("true", "看过了，不用改");
    f.fix_bug("B002").await.unwrap();
    assert_eq!(bugs::view(&f.project).unwrap().into_iter().find(|b| b.id == "B002").unwrap().status, bugs::FIXING);
}

/// 对话里开发改了不能改的文件（总体设计）：还原它、其余改动留着，让开发重做；之后照常检查和合并，不会每轮原地打转。
#[tokio::test]
async fn a_forbidden_change_in_a_chat_is_reverted_and_redone() {
    let mut f = fixture(true);
    // 第一次连总体设计一起改，之后只改实现
    let once = f.tmp.path().join("once");
    f.fake(&format!("if [ -f '{0}' ]; then {CHANGE}; else touch '{0}'; mkdir -p docs/技术设计; echo '# 改了' > docs/技术设计/总体设计.md; {CHANGE}; fi", once.display()), "改好了");
    f.send("f 返回 1").await.unwrap();
    assert_eq!(f.runs(), 2, "第一次越界，重做了一次");
    assert!(f.main_has("src/a.py"), "改动照常检查并合并");
    assert!(!f.main_has("docs/技术设计/总体设计.md"), "总体设计没进主分支");
    let view = f.view();
    assert!(view.messages.iter().any(|m| m.from == "系统" && m.text.contains("已经还原") && m.text.contains("总体设计")), "对话里写明还原了什么");
    assert_eq!(view.error, "");

    // 每次都改：试满次数后转为需升级，不再重试
    f.fake(&format!("mkdir -p docs/技术设计; echo '# 改了' > docs/技术设计/总体设计.md; {CHANGE}"), "改好了");
    let runs = f.runs();
    f.send("再改一次").await.unwrap();
    assert_eq!(f.runs(), runs + 2, "对话最多试两次");
    let view = f.view();
    assert_eq!(view.status, vibe::ESCALATE);
    assert!(view.reason.contains("不能改的文件"), "{}", view.reason);
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, &view.id);
    assert!(!worktree.join("docs/技术设计/总体设计.md").exists(), "越界的文件不留在工作区");
}

/// 对话可以单独选厂商和模型：只影响对话，不改角色配置；没选就跟随开发角色。
#[tokio::test]
async fn the_chat_can_use_its_own_engine_and_model() {
    let mut f = fixture(true);
    f.fake("printf '%s ' \"$@\" > \"$T/args\"", "好的");
    let roles = std::fs::read_to_string(f.app.root().join("roles.toml")).unwrap();
    let view = f.developer();
    assert_eq!((view.pick.engine.as_str(), view.using.engine.as_str(), view.last_engine.as_str()), ("", "claude", ""), "默认跟随开发");

    assert!(vibe::pick(&mut f.app, &f.project, Role::Developer, "没有的", "").is_err());
    vibe::pick(&mut f.app, &f.project, Role::Developer, "claude", "haiku-x").unwrap();
    f.send("改一下").await.unwrap();
    assert!(std::fs::read_to_string(f.tmp.path().join("args")).unwrap().contains("--model haiku-x"));
    assert_eq!(f.developer().last_engine, "claude");
    assert_eq!(std::fs::read_to_string(f.app.root().join("roles.toml")).unwrap(), roles, "不改角色的配置");

    // 结束对话后，下一个对话沿用；传空恢复跟随开发
    f.close().await;
    assert_eq!(f.developer().using, vibe::Pick { engine: "claude".into(), model: "haiku-x".into() });
    vibe::pick(&mut f.app, &f.project, Role::Developer, "", "忽略").unwrap();
    assert_eq!((f.developer().pick, f.developer().using.model), (vibe::Pick::default(), String::new()));
}

/// 中途换厂商：新厂商的会话看不到之前说的，要把没见过的对话和已改的文件带过去；换回来时只带它没见过的那段。
#[tokio::test]
async fn switching_engines_carries_what_the_new_session_has_not_seen() {
    let mut f = fixture(true);
    // 两个厂商都用假的：Claude 从标准输入读消息，Codex 从参数或标准输入读
    let t = f.tmp.path().to_path_buf();
    f.fake("printf '%s\\n' \"$line\" >> \"$T/claude-messages\"; mkdir -p docs/用例; [ -f docs/用例/a.md ] || printf '# a\\n\\n## C-甲-001 规则\\n类型：单元　验证：人工　需求：\\n\\n正文\\n' > docs/用例/a.md", "Claude 改好了");
    f.send("第一句").await.unwrap();
    assert_eq!(f.view().status, "待审", "{}", f.view().error);

    let codex = t.join("codex");
    std::fs::write(&codex, format!("#!/bin/sh\n{{ printf '%s\\n' \"$@\"; cat; }} >> '{0}/codex-messages'\necho '{{\"type\":\"thread.started\",\"thread_id\":\"t1\"}}'\necho '{{\"type\":\"item.completed\",\"item\":{{\"id\":\"i\",\"type\":\"agent_message\",\"text\":\"Codex 看过了\"}}}}'\necho '{{\"type\":\"turn.completed\",\"usage\":{{}}}}'\n", t.display())).unwrap();
    std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
    // 选厂商时可执行文件按默认找，会找到真的 Codex；这里改开发角色的配置，换厂商后的交接是同一段逻辑
    let claude_roles = std::fs::read_to_string(f.app.root().join("roles.toml")).unwrap();
    std::fs::write(f.app.root().join("roles.toml"), format!("[developer]\nengine = \"codex\"\nprogram = \"{}\"\n", codex.display())).unwrap();
    let view = f.developer();
    assert_eq!((view.using.engine.as_str(), view.last_engine.as_str()), ("codex", "claude"));
    f.send("第二句").await.unwrap();
    let seen = std::fs::read_to_string(t.join("codex-messages")).unwrap();
    for wanted in ["【提出人】第一句", "【开发】Claude 改好了", "docs/用例/a.md", "提出人现在说：\n第二句"] {
        assert!(seen.contains(wanted), "缺 {wanted}：{seen}");
    }

    std::fs::write(f.app.root().join("roles.toml"), claude_roles).unwrap();
    f.send("第三句").await.unwrap();
    let all = std::fs::read_to_string(t.join("claude-messages")).unwrap();
    let last = all.lines().last().unwrap();
    assert!(last.contains("第二句") && last.contains("Codex 看过了") && last.contains("第三句") && !last.contains("【提出人】第一句"), "换回来只带没见过的：{last}");
    // 没换厂商就原样发
    f.send("第四句").await.unwrap();
    let all = std::fs::read_to_string(t.join("claude-messages")).unwrap();
    assert!(!all.lines().last().unwrap().contains("【提出人】"));
}

/// 对话里留下成批的缓存文件：停下说清楚，清掉后改动还在，再说一句就接着合并。
#[tokio::test]
async fn bulk_caches_left_by_a_chat_can_be_cleared_on_their_own() {
    let mut f = fixture(true);
    f.fake(&format!("{CHANGE}; mkdir -p node_modules/a; i=0; while [ $i -lt 300 ]; do : > node_modules/a/$i; i=$((i+1)); done"), "改好了");
    assert!(f.send("f 返回 1").await.is_err());
    let view = f.view();
    assert!(view.error.contains("`node_modules` 多出 300 个文件"), "{}", view.error);
    assert_eq!((view.caches.len(), view.cleared), (1, false));
    assert!(!f.main_has("src/a.py"));

    let dirs = [view.caches[0].dir.clone()];
    flow::clear_caches(&mut f.app, &f.project, &view.id, &dirs).await.unwrap();
    let after = f.view();
    assert!(after.caches.is_empty() && after.error.is_empty(), "{}", after.error);
    assert!(after.cleared && !f.main_has("src/a.py"), "清完要说明还没提交、没合并");
    f.fake("true", "接着做完了");
    f.send("继续").await.unwrap();
    assert!(!f.view().cleared);
    assert!(f.main_has("src/a.py") && !f.project.path.join("node_modules").exists());
}

/// 项目写了启动命令、人也确认过，开发才有调试工具；凭证每次执行一换。
#[tokio::test]
async fn the_developer_gets_the_debug_tools_once_the_command_is_confirmed() {
    let mut f = fixture(true);
    let command = "npm run dev -- --port {port}";
    write(&f.project.path, "dev-service.json", &serde_json::json!({"command": command, "url": "http://127.0.0.1:{port}/"}).to_string());
    commit(&f.project.path, "启动命令");
    f.fake("printf '%s ' \"$@\" > \"$T/args\"", "好的");
    let args = |f: &Fixture| std::fs::read_to_string(f.tmp.path().join("args")).unwrap();
    f.send("看看").await.unwrap();
    assert!(args(&f).contains(r#"--mcp-config {"mcpServers":{}}"#), "没确认过：{}", args(&f));

    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, &f.view().id);
    crewforge_engine::debug::host(f.app.root()).unwrap().confirm_shown(&worktree, command).unwrap();
    f.send("再看看").await.unwrap();
    let first = args(&f);
    assert!(first.contains(r#""crewforge":{"#) && first.contains("Bearer ") && first.contains("--strict-mcp-config"), "{first}");
    f.send("还看").await.unwrap();
    let token = |text: &str| text.split("Bearer ").nth(1).unwrap()[..64].to_string();
    assert_ne!(token(&first), token(&args(&f)));
}

/// Codex 也拿得到调试工具：地址在参数里，凭证只在环境变量里，每次执行一换。
#[tokio::test]
async fn codex_gets_the_debug_tools_too() {
    let mut f = fixture(true);
    write(&f.project.path, "dev-service.json", r#"{"command": "x", "url": "http://127.0.0.1:{port}/"}"#);
    commit(&f.project.path, "启动命令");
    let dir = f.tmp.path().to_path_buf();
    let fake = dir.join("fake-codex");
    std::fs::write(&fake, format!("#!/bin/sh\ncat > /dev/null\nprintf '%s ' \"$@\" > '{0}/args'\nprintf '%s' \"$CREWFORGE_DEBUG_TOKEN\" > '{0}/token'\necho '{{\"type\":\"thread.started\",\"thread_id\":\"t-1\"}}'\necho '{{\"type\":\"item.completed\",\"item\":{{\"id\":\"i\",\"type\":\"agent_message\",\"text\":\"好的\"}}}}'\necho '{{\"type\":\"turn.completed\",\"usage\":{{\"input_tokens\":1,\"output_tokens\":1}}}}'\n", dir.display())).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(f.app.root().join("roles.toml"), format!("[developer]\nengine = \"codex\"\nprogram = \"{}\"\n", fake.display())).unwrap();
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
    f.send("看看").await.unwrap();
    assert!(!read("args").contains("mcp_servers") && read("token").is_empty(), "没确认过就没有");

    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, &f.view().id);
    crewforge_engine::debug::host(f.app.root()).unwrap().confirm_shown(&worktree, "x").unwrap();
    f.send("再看看").await.unwrap();
    let first = read("token");
    assert!(read("args").contains("mcp_servers.crewforge.url=\"http://127.0.0.1:") && first.len() == 64 && !read("args").contains(&first));
    f.send("还看").await.unwrap();
    assert!(read("args").contains("resume t-1") || read("args").contains("t-1"), "{}", read("args"));
    assert_ne!(read("token"), first);
}

/// Antigravity 从工作区里的插件拿调试工具：执行时在，跑完就没了，不算角色的改动。
#[tokio::test]
async fn antigravity_gets_the_debug_tools_through_a_temporary_plugin() {
    let mut f = fixture(true);
    write(&f.project.path, "dev-service.json", r#"{"command": "x", "url": "http://127.0.0.1:{port}/"}"#);
    commit(&f.project.path, "启动命令");
    let dir = f.tmp.path().to_path_buf();
    let fake = dir.join("fake-agy");
    std::fs::write(&fake, format!("#!/bin/sh\ncat .agents/plugins/crewforge/mcp_config.json > '{0}/plugin' 2>/dev/null || : > '{0}/plugin'\nprintf '%s ' \"$@\" > '{0}/args'\n{CHANGE}\necho '{{\"event\":\"init\",\"conversation_id\":\"c-1\"}}'\necho '{{\"event\":\"step_update\",\"step_update\":{{\"step_index\":1,\"state\":\"DONE\",\"step_type\":\"agent_response\",\"text_delta\":\"好的\"}}}}'\necho '{{\"event\":\"result\",\"result\":{{\"status\":\"SUCCESS\",\"response\":\"好的\"}}}}'\n", dir.display())).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(f.app.root().join("roles.toml"), format!("[developer]\nengine = \"antigravity\"\nprogram = \"{}\"\n", fake.display())).unwrap();
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
    f.send("看看").await.unwrap();
    assert!(read("plugin").is_empty() && !read("args").contains("mcp("), "没确认过就没有");

    let worktree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, &f.view().id);
    crewforge_engine::debug::host(f.app.root()).unwrap().confirm_shown(&worktree, "x").unwrap();
    f.send("再看看").await.unwrap();
    assert!(read("plugin").contains(r#""web":{"#) && read("plugin").contains("Bearer ") && read("args").contains("mcp(crewforge_web/*)"), "{}", read("plugin"));
    assert!(!worktree.join(".agents").exists());
    assert!(!git(&f.project.path, &["log", "--all", "--name-only", "--format="]).contains(".agents"), "没有提交进去");
}

/// 对话改代码的时候别的需求合进了主分支：两边合在一起重新检查过才合。
#[tokio::test]
async fn main_moving_while_the_chat_works_is_checked_together_before_merging() {
    let mut f = fixture(true);
    let main = f.project.path.display().to_string();
    // 开发改 src/a.py 的同时，主分支来了一个和它合不到一起的测试
    let change = format!(
        "{CHANGE}\nif [ ! -f '{main}/tests/test_main.py' ]; then printf 'import os, unittest\\n\\n\\nclass M(unittest.TestCase):\\n    def test_m(self):\\n        self.assertFalse(os.path.exists(\"src/a.py\") and not os.path.exists(\"src/ok.py\"))\\n' > '{main}/tests/test_main.py'; (unset GIT_DIR GIT_INDEX_FILE; cd '{main}' && git add -A && git -c user.name=t -c user.email=t@t commit -q --no-verify -m 别的需求); else touch src/ok.py; echo x > src/ok.py; fi"
    );
    f.fake(&change, "改好了");
    f.send("加一个函数").await.unwrap();
    assert_eq!(f.runs(), 2, "合在一起没过，退回开发再改");
    assert!(f.view().messages.iter().any(|m| m.from == "系统" && m.text.contains("系统检查没通过")));
    assert!(f.main_has("src/a.py") && f.main_has("src/ok.py"));
}

/// 需求没完成：挂在它下面的对话只能问，看的是需求分支；开发改了也还原，不碰需求的工作区。
/// 完成后同一条对话就能改，照常检查合并。
#[tokio::test]
async fn a_chat_under_a_requirement_only_asks_until_it_is_done() {
    let mut f = fixture(true);
    let dir = f.project.path.clone();
    let id = flow::create_requirement(&f.project, "退款", "M", "七天内可以退款").await.unwrap().id;
    // 需求分支上有还没合并的代码
    git(&dir, &["branch", &format!("req/{id}")]);
    let tree = f.tmp.path().join("req");
    git(&dir, &["worktree", "add", "-q", tree.to_str().unwrap(), &format!("req/{id}")]);
    write(&tree, "src/draft.py", "x = 1\n");
    commit(&tree, "做到一半");

    let prompt = f.tmp.path().join("prompt");
    let save = format!("printf '%s' \"$line\" > '{}'", prompt.display());
    f.chat = vibe::create(&mut f.app, &f.project, &id).unwrap();
    f.fake(&format!("{save}; test -f src/draft.py && touch '{}'; {CHANGE}", f.tmp.path().join("saw").display()), "是这样的");
    f.send("现在做到哪了").await.unwrap();
    assert!(f.tmp.path().join("saw").exists(), "看得到需求分支上的内容");
    let sent = std::fs::read_to_string(&prompt).unwrap();
    assert!(sent.contains("只回答问题") && sent.contains("退款") && sent.contains("现在做到哪了"), "{sent}");
    let view = f.view();
    assert!(view.read_only && view.requirement == id && view.error.is_empty(), "{view:?}");
    assert!(view.messages.iter().any(|m| m.from == "系统" && m.text.contains("已经还原")));
    assert!(!f.main_has("src/a.py") && !tree.join("src/a.py").exists());
    assert_eq!(vibe::list(&f.app, &f.project).unwrap()[0].requirement, id);
    // 流程没走完，不能绕过它直接在流程会话里改
    assert!(vibe::check_send(&f.app, &f.project, &id, "").is_err());

    // 完成
    git(&dir, &["merge", "-q", &format!("req/{id}")]);
    let file = std::fs::read_dir(dir.join("docs/需求")).unwrap().map(|e| e.unwrap().path()).find(|p| p.file_name().unwrap().to_string_lossy().starts_with(&id)).unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.lines().map(|l| if l.starts_with("状态：") { "状态：完成" } else { l }).collect::<Vec<_>>().join("\n") + "\n").unwrap();
    commit(&dir, "需求完成");
    f.fake(&format!("{save}; {CHANGE}"), "改好了");
    f.send("那就改一下").await.unwrap();
    assert!(!f.view().read_only);
    assert!(f.main_has("src/a.py"), "{} {}", f.view().reason, f.view().error);
    assert!(std::fs::read_to_string(&prompt).unwrap().contains("已经完成并合进主分支"), "规则变了要告诉它");
    f.send("再问一句").await.unwrap();
    assert!(!std::fs::read_to_string(&prompt).unwrap().contains("已经完成并合进主分支"), "说过的不重复");
}

/// 对话里先选说给谁：每个角色有自己的会话、模型和能改的范围；换角色时把它没见过的对话带过去。
#[tokio::test]
async fn a_chat_can_switch_roles() {
    let mut f = fixture(true);
    let t = f.tmp.path().display().to_string();
    let save = format!("printf '%s' \"$line\" > '{t}/said'; printf '%s ' \"$@\" > '{t}/args'");
    f.fake(&format!("{save}; {CHANGE}"), "写好了");
    f.send("加一个函数").await.unwrap();
    let said = || std::fs::read_to_string(format!("{t}/said")).unwrap();
    let args = || std::fs::read_to_string(format!("{t}/args")).unwrap();

    // 换成架构师：它的职责、它的模型，看得到之前的对话；改自己的文档照常合并
    vibe::pick(&mut f.app, &f.project, Role::Architect, "claude", "opus-x").unwrap();
    f.role = Role::Architect;
    f.fake(&format!("{save}; echo '# 说明' > docs/说明.md"), "写了说明");
    f.send("写个说明").await.unwrap();
    assert!(args().contains("你是架构师") && args().contains("--model opus-x"), "{}", args());
    assert!(said().contains("【提出人】加一个函数") && said().contains("【开发】写好了") && said().contains("提出人现在说：") , "{}", said());
    assert!(f.main_has("docs/说明.md"), "{} {}", f.view().reason, f.view().error);
    let view = f.view();
    assert_eq!(view.role, "architect");
    assert!(view.messages.iter().any(|m| m.from == "架构师"));
    assert_eq!(f.developer().pick, vibe::Pick::default(), "只影响这个角色");

    // 架构师改代码：不归它，还原；连着两次就都不留，不算超出小改动
    let runs = f.runs();
    f.fake("mkdir -p lib; echo 'x = 1' > lib/c.py; echo '改' >> docs/说明.md", "改了代码");
    f.send("顺便改下代码").await.unwrap();
    assert_eq!(f.runs(), runs + 2);
    assert_eq!(f.view().status, vibe::OPEN);
    assert!(!f.main_has("lib/c.py") && f.view().messages.iter().any(|m| m.from == "系统" && m.text.contains("换成对应的角色")));

    // 换回开发：接着它原来的会话，补上没见过的；工作区是干净的，不会被上一个角色挡住
    f.role = Role::Developer;
    f.fake(&format!("{save}; echo '# 又改' >> src/a.py"), "好了");
    f.send("接着改").await.unwrap();
    assert!(said().contains("【架构师】写了说明") && !said().contains("【开发】写好了"), "{}", said());
    let last = f.app.events().unwrap().events.into_iter().rev().find(|e| e.kind == "run_started").unwrap().data;
    assert!(last["role"] == "developer" && last["resumed"] == true);
    assert!(std::fs::read_to_string(f.project.path.join("src/a.py")).unwrap().contains("又改"), "{} {}", f.view().reason, f.view().error);
}
