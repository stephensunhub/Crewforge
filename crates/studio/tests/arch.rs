//! 架构会话：项目级的基础设施和总体架构只在这里讨论和修改；独立工作区、单一会话、改动经人批准才合并。
//! 假 CLI；git、python、项目检查用真的。

use crewforge_engine::provider::claude::{AgentEvent, ApprovalRequest, Decision};
use crewforge_store::app::{AppData, Project};
use crewforge_studio::arch;
use crewforge_studio::flow::{self, Observer};
use crewforge_studio::role::Role;
use crewforge_studio::session::{self, ARCH, Approver, Mode, Request};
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

const OVERALL_DOC: &str = "# 总体设计\n\n## 目标与约束\n\n命令行小工具。\n\n## 技术栈\n\n| 项目 | 选型 | 版本 | 原因 |\n|---|---|---|---|\n| 语言 | Python | 3.12 | 够用 |\n| 集成测试 | 起真实的命令行进程，喂真实的输入 | — | 像用户一样用 |\n\n## 总体架构\n\n单进程。\n\n| 部分 | 类型 | 技术 | 负责 | 依赖 |\n|---|---|---|---|---|\n| cli | 进程 | Python | 全部 | — |\n\n## 外部依赖\n\n无\n";
/// 写出合格的总体设计
const WRITE_OVERALL: &str = "mkdir -p docs/技术设计; cp \"$T/overall.md\" docs/技术设计/总体设计.md";

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = AppData::open(tmp.path().join("data")).unwrap();
    let company = app.create_company("公司", "").unwrap();
    let project = app.create_project(&company.id, "商店", "算退款", &tmp.path().join("shop")).unwrap();
    require_trailer(&project.path);
    std::fs::write(tmp.path().join("overall.md"), OVERALL_DOC).unwrap();
    Fixture { tmp, app, project }
}

impl Fixture {
    /// body 是每次执行时跑的 shell；每次收到的消息和命令行参数都记下来。
    fn fake(&self, body: &str, reply: &str) {
        let t = self.tmp.path().display();
        let script = format!(
            "#!/bin/sh\nT='{t}'\nread -r line\nprintf '%s\\n' \"$line\" >> \"$T/messages\"\nprintf '%s\\0' \"$@\" > \"$T/args\"\nprintf 'run\\n' >> \"$T/runs\"\n\
             echo '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"x\"}}'\n{body}\n\
             echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"{reply}\",\"usage\":{{}}}}'\n"
        );
        let path = self.tmp.path().join("fake");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let toml: String = Role::ALL.iter().map(|r| format!("[{}]\nprogram = \"{}\"\n", r.key(), path.display())).collect();
        std::fs::write(self.app.root().join("roles.toml"), toml).unwrap();
    }

    async fn send(&mut self, message: &str) -> anyhow::Result<()> {
        arch::send(&mut self.app, &self.project, message, &Deny, &Quiet).await
    }

    async fn view(&self) -> arch::View {
        arch::view(&self.app, &self.project).await.unwrap()
    }

    fn main_has(&self, path: &str) -> bool {
        self.project.path.join(path).is_file()
    }

    fn runs(&self) -> usize {
        std::fs::read_to_string(self.tmp.path().join("runs")).map(|t| t.lines().count()).unwrap_or(0)
    }

    fn args(&self) -> Vec<String> {
        std::fs::read(self.tmp.path().join("args")).map(|b| String::from_utf8_lossy(&b).split('\0').map(str::to_string).collect()).unwrap_or_default()
    }

    fn last_message(&self) -> String {
        std::fs::read_to_string(self.tmp.path().join("messages")).unwrap_or_default().lines().last().unwrap_or_default().to_string()
    }

    fn session_id(&self) -> String {
        let args = self.args();
        let at = args.iter().position(|a| a == "--session-id" || a == "--resume").expect("参数里要有会话号");
        args[at + 1].clone()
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
async fn design_in_its_own_workspace_waits_for_approval_and_then_merges() {
    let mut f = fixture();
    f.fake(WRITE_OVERALL, "按这个定");
    assert!(f.view().await.files.is_empty() && !f.view().await.has_session);

    f.send("做个命令行小工具，用 Python").await.unwrap();
    let view = f.view().await;
    assert_eq!(view.files, ["docs/技术设计/总体设计.md"]);
    assert!(view.diff.contains("Python") && view.has_session, "{view:?}");
    assert_eq!(view.messages.iter().map(|m| m.from.as_str()).collect::<Vec<_>>(), ["人", "架构师", "系统"]);
    assert!(view.messages[2].text.contains("这一轮改了") && view.messages[2].text.contains("总体设计.md"), "{:?}", view.messages[2]);
    assert!(!f.main_has("docs/技术设计/总体设计.md"), "批准之前主分支没有");
    // 但“总体设计”标签能看到草稿：内容和小节都有
    let draft = view.draft.as_ref().expect("等批准的改动里有总体设计");
    assert!(draft.content.contains("Python") && draft.map.children.iter().any(|c| c.label == "技术栈"), "{draft:?}");
    // 独立的工作区和分支，不和需求的混在一起
    let manager = crewforge_engine::workspace::WorkspaceManager::new(f.app.root());
    assert_ne!(manager.worktree_path(&f.project.path, ARCH), manager.worktree_path(&f.project.path, "001"));
    assert_eq!(git(&manager.worktree_path(&f.project.path, ARCH), &["branch", "--show-current"]), "arch");

    // 再问一句、这一轮没有新改动：要说之前的改动还在等批准，不能说“没有变化”
    f.fake("true", "还在这里");
    f.send("做到哪了？").await.unwrap();
    let note = f.view().await.messages.last().unwrap().text.clone();
    assert!(note.contains("没有新的改动") && note.contains("总体设计.md") && note.contains("还没写进项目") && !note.contains("没有变化"), "{note}");
    assert!(f.view().await.draft.is_some());

    arch::accept(&mut f.app, &f.project, &Quiet).await.unwrap();
    assert!(f.main_has("docs/技术设计/总体设计.md") && f.view().await.files.is_empty() && f.view().await.draft.is_none());
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]), "");
    // 文档页把它单独成组
    let docs = crewforge_studio::docs::view(&f.app, &f.project).await.unwrap();
    assert!(docs.files.iter().any(|d| d.path == "docs/技术设计/总体设计.md" && d.group == "总体设计" && d.map.children.iter().any(|c| c.label == "技术栈")));
}

#[tokio::test]
async fn every_message_continues_the_same_session() {
    let mut f = fixture();
    f.fake("true", "好");
    f.send("先聊聊").await.unwrap();
    let first = f.session_id();
    assert!(f.args().contains(&"--session-id".to_string()), "第一次建会话");
    f.send("再改一点").await.unwrap();
    assert!(f.args().contains(&"--resume".to_string()), "之后续用");
    assert_eq!(f.session_id(), first);
    // 架构修改合并之后再说话，也还是这一个会话
    f.fake(WRITE_OVERALL, "写了");
    f.send("写下来").await.unwrap();
    arch::accept(&mut f.app, &f.project, &Quiet).await.unwrap();
    f.send("再补充").await.unwrap();
    assert_eq!(f.session_id(), first);
}

#[tokio::test]
async fn only_architecture_documents_can_be_changed_here() {
    let mut f = fixture();
    f.fake("mkdir -p src; echo 'x = 1' > src/a.py", "写了代码");
    let refused = f.send("搭骨架").await.unwrap_err().to_string();
    assert!(refused.contains("不该改的文件") && refused.contains("src/a.py"), "{refused}");
    assert!(f.view().await.files.is_empty(), "没提交");

    // 需求流程里的架构师和对话里的开发都改不了总体设计
    flow::create_requirement(&f.project, "退款", "M", "退款").await.unwrap();
    f.fake(WRITE_OVERALL, "写了");
    let out = session::run(&mut f.app, &Request { project: &f.project, target: "001", role: Role::Architect, instruction: "写设计", mode: Mode::Normal, purpose: "design" }, &Deny, &|_| {}).await.unwrap();
    assert_eq!(out.forbidden, ["docs/技术设计/总体设计.md"], "{out:?}");
    assert!(out.commit.is_none());
}

#[tokio::test]
async fn badly_formatted_documents_are_sent_back_and_then_stop() {
    let mut f = fixture();
    f.fake("mkdir -p docs/技术设计; echo '# 总体设计' > docs/技术设计/总体设计.md", "写了");
    let refused = f.send("定一下").await.unwrap_err().to_string();
    assert!(refused.contains("格式还不合格") && refused.contains("技术栈"), "{refused}");
    assert_eq!(f.runs(), 2, "退回过一次");
    assert!(!f.main_has("docs/技术设计/总体设计.md"));
    // 不合格的不能合并
    assert!(arch::accept(&mut f.app, &f.project, &Quiet).await.unwrap_err().to_string().contains("不能合并"));
    // 改对之后可以
    f.fake(WRITE_OVERALL, "改好了");
    f.send("按格式改").await.unwrap();
    arch::accept(&mut f.app, &f.project, &Quiet).await.unwrap();
    assert!(f.main_has("docs/技术设计/总体设计.md"));
}

#[tokio::test]
async fn discarding_resets_the_workspace_and_keeps_the_session() {
    let mut f = fixture();
    f.fake(WRITE_OVERALL, "写了");
    assert!(arch::discard(&mut f.app, &f.project).await.is_err(), "没有改动不用放弃");
    f.send("定一下").await.unwrap();
    let id = f.session_id();
    arch::discard(&mut f.app, &f.project).await.unwrap();
    assert!(f.view().await.files.is_empty() && !f.main_has("docs/技术设计/总体设计.md"));
    f.send("换个想法").await.unwrap();
    assert_eq!(f.session_id(), id, "放弃改动不换会话");
}

#[tokio::test]
async fn compacting_sends_the_compact_command_to_the_same_session() {
    let mut f = fixture();
    f.fake("true", "好");
    assert!(arch::compact(&mut f.app, &f.project, &Deny, &Quiet).await.is_err(), "还没有会话");
    f.send("聊聊").await.unwrap();
    let id = f.session_id();
    arch::compact(&mut f.app, &f.project, &Deny, &Quiet).await.unwrap();
    assert!(f.last_message().contains(r#""content":"/compact""#), "{}", f.last_message());
    assert_eq!(f.session_id(), id);
    assert!(f.args().contains(&"--resume".to_string()));
    assert!(f.view().await.messages.iter().any(|m| m.from == "系统" && m.text.contains("已压缩")));
}

#[tokio::test]
async fn every_turn_says_plainly_whether_any_file_was_changed() {
    let mut f = fixture();
    f.fake("true", "我有几个问题想先问你");
    f.send("做个小游戏").await.unwrap();
    let view = f.view().await;
    let last = view.messages.last().unwrap();
    assert_eq!(last.from, "系统");
    assert!(last.text.contains("没有改动任何文件"), "{last:?}");
    assert!(view.files.is_empty());
}

/// 骨架是给从零开始的项目的：单元门禁接入了就说明工程已经有了，不再提示。
#[tokio::test]
async fn scaffold_is_only_suggested_until_the_unit_gate_is_wired() {
    let f = fixture();
    assert!(f.view().await.needs_scaffold);
    let path = f.project.path.join("quality-gates.json");
    let mut gates: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    gates["gates"]["unit"] = serde_json::json!({"status": "已接入", "command": "true"});
    std::fs::write(&path, gates.to_string()).unwrap();
    assert!(!f.view().await.needs_scaffold);
}
