//! 假 CLI（shell 脚本，输出 stream-json）跑角色会话；git 和项目模板用真的。

use crewforge_engine::provider::claude::{ApprovalRequest, Decision};
use crewforge_store::app::{AppData, Project};
use crewforge_store::repo::{NewRequirement, Repo};
use crewforge_studio::role::Role;
use crewforge_studio::session::{self, Approver, Mode, Outcome, Request};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

struct Fixture {
    tmp: tempfile::TempDir,
    app: AppData,
    project: Project,
}

#[derive(Default)]
struct Deny(Mutex<Vec<String>>);
impl Approver for Deny {
    async fn ask(&self, _role: Role, request: &ApprovalRequest, _reason: &str) -> Decision {
        self.0.lock().unwrap().push(request.input["command"].as_str().unwrap_or_default().to_string());
        Decision::Deny("测试里一律拒绝".into())
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").current_dir(dir).args(["-c", "core.quotepath=false"]).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = AppData::open(tmp.path().join("data")).unwrap();
    let company = app.create_company("示例公司", "").unwrap();
    app.set_standards(&company.id, "# 公司规范\n\n- 金额用整数分。\n").unwrap();
    let project = app.create_project(&company.id, "商店", "算退款", &tmp.path().join("shop")).unwrap();
    let repo = Repo::open(&project.path).unwrap();
    repo.create_requirement(&NewRequirement { name: "退款".into(), level: "M".into(), goal: "能退款".into(), ..Default::default() })
        .unwrap();
    std::fs::create_dir_all(project.path.join("docs/任务")).unwrap();
    std::fs::write(project.path.join("docs/任务/001-退款.md"), "# 001 退款 任务\n\n- [ ] 001-1 实现退款\n\n## 进度\n").unwrap();
    git(&project.path, &["add", "-A"]);
    git(&project.path, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "需求 001"]);
    Fixture { tmp, app, project }
}

impl Fixture {
    /// 装一个假 CLI：记下启动参数和收到的消息，执行 body，然后返回成功结果。
    fn fake(&self, body: &str) {
        let dir = self.tmp.path();
        let script = format!(
            "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" >> '{d}/messages'\nprintf '%s\\0' \"$@\" > '{d}/args'\n\
             echo '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"x\"}}'\n{body}\n\
             echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"完成\",\"usage\":{{\"input_tokens\":3,\"output_tokens\":2}}}}'\n",
            d = dir.display()
        );
        let path = dir.join("fake");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let toml: String = Role::ALL
            .iter()
            .map(|r| format!("[{}]\nprogram = \"{}\"\n", r.key(), path.display()))
            .collect();
        std::fs::write(self.app.root().join("roles.toml"), toml).unwrap();
    }

    async fn run(&mut self, target: &str, role: Role, instruction: &str, approver: &Deny) -> anyhow::Result<Outcome> {
        let request = Request { project: &self.project, target, role, instruction, mode: Mode::Normal, purpose: "manual" };
        session::run(&mut self.app, &request, approver, &|_| {}).await
    }

    fn args(&self) -> Vec<String> {
        let raw = std::fs::read_to_string(self.tmp.path().join("args")).unwrap();
        raw.split('\0').map(str::to_string).collect()
    }

    fn last_message(&self) -> String {
        let raw = std::fs::read_to_string(self.tmp.path().join("messages")).unwrap();
        let line: serde_json::Value = serde_json::from_str(raw.lines().last().unwrap()).unwrap();
        line["message"]["content"].as_str().unwrap().to_string()
    }

    fn events(&self, kind: &str) -> usize {
        self.app.events().unwrap().events.iter().filter(|e| e.kind == kind).count()
    }
}

fn after<'a>(args: &'a [String], flag: &str) -> &'a str {
    &args[args.iter().position(|a| a == flag).unwrap_or_else(|| panic!("没有 {flag}")) + 1]
}

#[tokio::test]
async fn three_roles_each_complete_one_run_on_the_requirement_branch() {
    let mut f = fixture();
    let deny = Deny::default();

    f.fake("mkdir -p docs/技术设计; echo '# 退款' > docs/技术设计/退款.md");
    let architect = f.run("001", Role::Architect, "写技术设计", &deny).await.unwrap();
    assert_eq!(architect.changed, ["docs/技术设计/退款.md"]);
    assert!(architect.forbidden.is_empty() && architect.commit.is_some());
    assert_eq!(architect.branch, "req/001");
    let message = f.last_message();
    for expected in ["算退款", "金额用整数分", "# 项目入口（AGENTS.md）", "能退款", "写技术设计"] {
        assert!(message.contains(expected), "首条消息缺少 {expected}：{message}");
    }
    let system = after(&f.args(), "--append-system-prompt").to_string();
    assert!(system.contains("你是架构师") && system.contains("# 工作规范") && !system.contains("## 任务边界"), "带设置页的规范，不再摘 core.md：{system}");

    f.fake("mkdir -p docs/用例; printf '# 退款\\n\\n## C-退款-001 可退款\\n类型：集成　验证：自动\\n' > docs/用例/退款.md");
    let tester = f.run("001", Role::Tester, "写用例", &deny).await.unwrap();
    assert!(after(&f.args(), "--append-system-prompt").contains("类型：集成"), "测试角色要知道用例格式");
    assert_eq!(tester.changed, ["docs/用例/退款.md"]);
    assert!(tester.forbidden.is_empty() && tester.commit.is_some());
    // 同一个工作区，能看到架构师的设计
    assert!(f.last_message().contains("docs/技术设计/退款.md"));

    f.fake("mkdir -p src; echo 'x = 1' > src/refund.py; echo '{}' > quality-gates.json.new; mv quality-gates.json.new knowledge-baseline.json");
    let developer = f.run("001-1", Role::Developer, "实现", &deny).await.unwrap();
    assert!(developer.forbidden.is_empty(), "{:?}", developer.forbidden);
    assert_eq!(developer.review, ["knowledge-baseline.json"], "检查配置的改动单独列出");
    assert!(f.last_message().contains("001-1 实现退款"));

    assert_eq!(git(&developer.worktree, &["log", "--format=%an", "-3"]), "开发\n测试\n架构师");
    assert!(!f.project.path.join("src/refund.py").exists(), "没有合并到主工作区");
    assert_eq!((f.events("run_started"), f.events("run_finished"), f.events("session_ready")), (3, 3, 3));
}

#[tokio::test]
async fn files_outside_the_role_are_not_committed() {
    let mut f = fixture();
    let deny = Deny::default();
    // 自己提交了越界的文件，也要被发现并退回
    f.fake("mkdir -p src; echo 'x = 1' > src/a.py; git add -A; git -c user.name=a -c user.email=a@a commit -qm 偷偷提交; echo '# 记' > docs/记.md");
    let out = f.run("001", Role::Architect, "写设计", &deny).await.unwrap();
    assert_eq!(out.forbidden, ["src/a.py"]);
    assert!(out.commit.is_none());
    assert_eq!(git(&out.worktree, &["log", "--format=%s", "-1"]), "需求 001", "会话自己的提交被退回");
    assert!(out.worktree.join("src/a.py").exists(), "文件内容保留");

    f.fake("true");
    let blocked = f.run("001", Role::Developer, "实现", &deny).await.unwrap_err().to_string();
    assert!(blocked.contains("没提交的改动"), "{blocked}");

    // 原来的角色返工：续接会话，清掉越界文件后提交
    f.fake("rm -r src");
    let fixed = f.run("001", Role::Architect, "去掉代码", &deny).await.unwrap();
    assert!(fixed.resumed && fixed.forbidden.is_empty() && fixed.commit.is_some());
    assert_eq!(fixed.changed, ["docs/记.md"]);
    assert_eq!(f.last_message(), "去掉代码", "续接时只发指示");
}

#[tokio::test]
async fn rework_resumes_the_same_session_but_other_roles_get_new_ones() {
    let mut f = fixture();
    let deny = Deny::default();
    f.fake("true");
    f.run("001", Role::Architect, "一", &deny).await.unwrap();
    let first = after(&f.args(), "--session-id").to_string();
    f.run("001", Role::Architect, "二", &deny).await.unwrap();
    assert_eq!(after(&f.args(), "--resume"), first);
    f.run("001", Role::Tester, "三", &deny).await.unwrap();
    assert_ne!(after(&f.args(), "--session-id"), first);
}

#[tokio::test]
async fn risky_commands_ask_the_human_and_failures_are_recorded() {
    let mut f = fixture();
    let deny = Deny::default();
    f.fake("echo '{\"type\":\"control_request\",\"request_id\":\"r1\",\"request\":{\"subtype\":\"can_use_tool\",\"tool_name\":\"Bash\",\"input\":{\"command\":\"git push origin main\"},\"tool_use_id\":\"t1\"}}'; read -r answer");
    f.run("001", Role::Developer, "推送", &deny).await.unwrap();
    assert_eq!(*deny.0.lock().unwrap(), ["git push origin main"]);
    assert_eq!(f.events("approval"), 1);

    f.fake("echo '出错了' >&2; exit 1");
    let error = f.run("001", Role::Tester, "失败", &deny).await.unwrap_err().to_string();
    assert!(error.contains("出错了"), "{error}");
    assert_eq!(f.events("run_failed"), 1);

    assert!(f.run("009", Role::Tester, "没有这个需求", &deny).await.is_err());
    let missing: PathBuf = f.tmp.path().join("data/roles.toml");
    std::fs::write(missing, "[manager]\n").unwrap();
    assert!(f.run("001", Role::Tester, "配置错", &deny).await.is_err());
}

#[tokio::test]
async fn settings_pause_domains_quota_and_disabled_engine_apply_to_runs() {
    use crewforge_store::settings::{self, Settings};
    let mut f = fixture();
    let deny = Deny::default();
    let root = f.app.root().to_path_buf();
    let save = |s: Settings| settings::save(&root, &s).unwrap();
    f.fake("true");

    save(Settings { paused: true, ..Default::default() });
    assert!(f.run("001", Role::Tester, "一", &deny).await.unwrap_err().to_string().contains("暂停"));
    save(Settings { disabled_engines: vec!["claude".into()], ..Default::default() });
    assert!(f.run("001", Role::Tester, "一", &deny).await.unwrap_err().to_string().contains("已停用"));

    save(Settings { sandbox_domains: vec!["example.test".into()], ..Default::default() });
    f.run("001", Role::Tester, "一", &deny).await.unwrap();
    assert!(after(&f.args(), "--settings").contains("example.test"));

    let reset = 4_000_000_000i64;
    f.app.append_event("rate_limit", None, serde_json::json!({"five_hour": 0.97, "five_resets_at": reset})).unwrap();
    assert!(f.run("001", Role::Tester, "二", &deny).await.unwrap_err().to_string().contains("97%"));
    save(Settings { pause_at_percent: 0, ..Default::default() });
    f.run("001", Role::Tester, "二", &deny).await.unwrap();
    // 过期的读数不拦
    save(Settings::default());
    f.app.append_event("rate_limit", None, serde_json::json!({"five_hour": 0.99, "five_resets_at": 1})).unwrap();
    f.run("001", Role::Tester, "三", &deny).await.unwrap();

    crewforge_studio::role::save_config(&root, Role::Tester, "claude", "claude-sonnet-5-5").unwrap();
    let kept = crewforge_studio::role::load_config(&root, Role::Tester).unwrap();
    assert_eq!(kept.model, "claude-sonnet-5-5");
    assert!(!kept.program.is_empty(), "改模型不丢其他项");
    f.run("001", Role::Tester, "四", &deny).await.unwrap();
    assert_eq!(after(&f.args(), "--model"), "claude-sonnet-5-5");
}

/// 记录里有指令、文字、工具和结果；执行中可以停掉。
#[tokio::test]
async fn runs_are_recorded_and_can_be_stopped() {
    use crewforge_studio::transcript;
    let mut f = fixture();
    f.fake(r#"echo '{"type":"assistant","message":{"content":[{"type":"text","text":"先看看"},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}'
echo '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"AGENTS.md","is_error":false}]}}'"#);
    f.run("001", Role::Developer, "看一下目录", &Deny::default()).await.unwrap();
    let entries = transcript::read(f.app.root(), &f.project.id, "001", 50).unwrap();
    assert_eq!(entries.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(), ["run_start", "text", "tool", "result", "run_end"]);
    assert_eq!(entries[0].data["instruction"], "看一下目录");
    assert_eq!((entries[3].data["content"].as_str(), entries[4].data["is_error"].as_bool()), (Some("AGENTS.md"), Some(false)));

    f.fake("sleep 30");
    let project_id = f.project.id.clone();
    assert!(!session::stop(&project_id, "001"), "没有在执行");
    let stopper = tokio::spawn(async move {
        for _ in 0..200 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            if session::stop(&project_id, "001") {
                return;
            }
        }
    });
    let started = std::time::Instant::now();
    let error = f.run("001", Role::Developer, "很慢的事", &Deny::default()).await.unwrap_err().to_string();
    stopper.await.unwrap();
    assert!(error.contains("已由你停止"), "{error}");
    assert!(started.elapsed().as_secs() < 20, "不等假 CLI 睡完");
}

#[tokio::test]
async fn finished_sessions_can_be_taken_over_in_a_terminal() {
    use crewforge_studio::session;
    let mut f = fixture();
    assert!(session::resumable(&f.app, &f.project, "001").unwrap().is_empty(), "还没有工作区");
    f.fake("true");
    f.run("001", Role::Developer, "看一下", &Deny::default()).await.unwrap();
    let targets = session::resumable(&f.app, &f.project, "001").unwrap();
    assert_eq!(targets.len(), 1);
    assert_eq!((targets[0].role, targets[0].workspace.as_str()), ("developer", "001"));
    assert!(targets[0].command.starts_with("claude --resume "), "{}", targets[0].command);
}

#[tokio::test]
async fn each_role_gets_common_and_own_rules_and_edits_apply_to_the_next_run() {
    let mut f = fixture();
    let deny = Deny::default();
    f.fake("true");
    let marks = [(Role::Architect, "只设计能跑通"), (Role::Tester, "每条验收标准"), (Role::Developer, "先查全部调用方")];
    for (role, own) in marks {
        f.run("001", role, "一", &deny).await.unwrap();
        let system = after(&f.args(), "--append-system-prompt").to_string();
        assert!(system.contains("到了就停") && system.contains(own), "{system}");
        assert!(marks.iter().filter(|(r, _)| *r != role).all(|(_, other)| !system.contains(other)), "不带别的角色的：{system}");
    }
    let root = f.app.root().to_path_buf();
    crewforge_store::settings::save_rules(&root, "developer", "金额一律用整数分").unwrap();
    f.run("001", Role::Developer, "二", &deny).await.unwrap();
    assert!(f.args().contains(&"--resume".to_string()));
    let system = after(&f.args(), "--append-system-prompt").to_string();
    assert!(system.contains("金额一律用整数分") && !system.contains("先查全部调用方"), "{system}");
    assert_eq!(f.last_message(), "二", "Claude 走系统提示，不在消息里重复");
    crewforge_store::settings::save_rules(&root, "developer", "").unwrap();
    crewforge_store::settings::save_rules(&root, "common", "  ").unwrap();
    f.run("001", Role::Developer, "三", &deny).await.unwrap();
    assert!(!after(&f.args(), "--append-system-prompt").contains("# 工作规范"));
}

#[tokio::test]
async fn codex_sessions_resume_with_its_own_id_and_count_only_new_usage() {
    let mut f = fixture();
    let deny = Deny::default();
    let d = f.tmp.path().display().to_string();
    // 用量是整个会话的累计值：每跑一次多一份
    let script = format!(
        "#!/bin/sh\ncat > '{d}/prompt'\nprintf '%s\\0' \"$@\" > '{d}/args'\necho x >> '{d}/turns'\nn=$(($(wc -l < '{d}/turns')))\n\
         echo '{{\"type\":\"thread.started\",\"thread_id\":\"codex-thread\"}}'\n\
         echo '{{\"type\":\"item.completed\",\"item\":{{\"id\":\"item_0\",\"type\":\"agent_message\",\"text\":\"完成\"}}}}'\n\
         echo \"{{\\\"type\\\":\\\"turn.completed\\\",\\\"usage\\\":{{\\\"input_tokens\\\":$((n*100)),\\\"cached_input_tokens\\\":$((n*60)),\\\"output_tokens\\\":$((n*7))}}}}\"\n"
    );
    let path = f.tmp.path().join("codex");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let toml: String = Role::ALL.iter().map(|r| format!("[{}]\nengine = \"codex\"\nprogram = \"{}\"\n", r.key(), path.display())).collect();
    std::fs::write(f.app.root().join("roles.toml"), toml).unwrap();

    let first = f.run("001", Role::Architect, "写技术设计", &deny).await.unwrap();
    assert!(!first.resumed && !f.args().contains(&"resume".to_string()));
    let domains = f.args().into_iter().find(|a| a.starts_with("features.network_proxy.domains=")).unwrap();
    assert!(domains.contains("registry.npmjs.org") && !domains.contains("github.com"), "没有审批拦推送：{domains}");
    let second = f.run("001", Role::Architect, "再看一遍", &deny).await.unwrap();
    assert!(second.resumed && f.args().contains(&"resume".to_string()) && f.args().contains(&"codex-thread".to_string()));
    // Codex 续接不重发系统提示，规范跟着消息给
    let prompt = std::fs::read_to_string(f.tmp.path().join("prompt")).unwrap();
    assert!(prompt.starts_with("# 工作规范") && prompt.ends_with("# 本次指示\n\n再看一遍"), "{prompt}");
    f.run("001", Role::Architect, "第三次", &deny).await.unwrap();
    for result in [&first.result, &second.result] {
        assert_eq!((result.input_tokens, result.output_tokens, result.cache_read_tokens), (Some(40), Some(7), Some(60)));
    }
    let recorded: Vec<u64> = f.app.events().unwrap().events.iter().filter(|e| e.kind == "run_finished").filter_map(|e| e.data["output_tokens"].as_u64()).collect();
    assert_eq!(recorded, [7, 7, 7]);
}

/// Claude 续接时 CLI 报的费用和按模型用量是会话累计值：只记本次的，旧记录（没有累计值字段）也接得上。
#[tokio::test]
async fn claude_cost_is_recorded_per_run_when_a_session_is_resumed() {
    let mut f = fixture();
    let deny = Deny::default();
    // 累计：每跑一次多 0.5 美元、7 个输出 token
    let d = f.tmp.path().display().to_string();
    let script = format!(
        "#!/bin/sh\nread -r line\necho x >> '{d}/turns'\nn=$(($(wc -l < '{d}/turns')))\n\
         echo '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"x\"}}'\n\
         cost=$((n/2)).$((n%2*5))\n\
         echo \"{{\\\"type\\\":\\\"result\\\",\\\"subtype\\\":\\\"success\\\",\\\"is_error\\\":false,\\\"result\\\":\\\"完成\\\",\\\"total_cost_usd\\\":$cost,\\\"usage\\\":{{\\\"output_tokens\\\":7}},\\\"modelUsage\\\":{{\\\"sonnet\\\":{{\\\"outputTokens\\\":$((n*7)),\\\"costUSD\\\":$cost}}}}}}\"\n"
    );
    let path = f.tmp.path().join("fake");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let toml: String = Role::ALL.iter().map(|r| format!("[{}]\nprogram = \"{}\"\n", r.key(), path.display())).collect();
    std::fs::write(f.app.root().join("roles.toml"), toml).unwrap();

    f.run("001", Role::Architect, "一", &deny).await.unwrap();
    // 把第一条改成旧版写的样子
    let events = f.app.root().join("events.jsonl");
    let old: String = std::fs::read_to_string(&events)
        .unwrap()
        .lines()
        .map(|l| {
            let mut e: serde_json::Value = serde_json::from_str(l).unwrap();
            e["data"].as_object_mut().unwrap().remove("session_total");
            format!("{e}\n")
        })
        .collect();
    std::fs::write(&events, old).unwrap();

    for instruction in ["二", "三"] {
        let out = f.run("001", Role::Architect, instruction, &deny).await.unwrap();
        assert!(out.resumed);
        assert_eq!((out.result.cost_usd, out.result.models[0].output, out.result.models[0].cost_usd), (Some(0.5), 7, Some(0.5)));
    }
    let runs: Vec<_> = f.app.events().unwrap().events.into_iter().filter(|e| e.kind == "run_finished").map(|e| e.data).collect();
    assert_eq!(runs.iter().map(|d| d["cost_usd"].as_f64().unwrap()).collect::<Vec<_>>(), [0.5, 0.5, 0.5]);
    assert_eq!(runs[2]["session_total"]["cost_usd"], 1.5);
    assert_eq!(runs[2]["session_total"]["models"][0]["output"], 21);
}

/// 排队等名额的：能停；期间点了暂停，轮到时也不再开始。
#[tokio::test]
async fn a_queued_run_can_be_stopped_and_obeys_a_later_pause() {
    use crewforge_store::settings::{self, Settings};
    let (mut busy, mut queued) = (fixture(), fixture());
    busy.fake("sleep 6");
    queued.fake("true");
    let root = queued.app.root().to_path_buf();
    settings::save(&root, &Settings { concurrency: 1, ..Default::default() }).unwrap();
    let id = queued.project.id.clone();
    let (deny, other) = (Deny::default(), Deny::default());
    let first = busy.run("001", Role::Developer, "占着名额", &other);
    let rest = async {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let started = std::time::Instant::now();
        let stop = async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            assert!(session::stop(&id, "001"), "排队时也认得出来");
        };
        let (error, ()) = tokio::join!(queued.run("001", Role::Developer, "排队", &deny), stop);
        assert!(error.unwrap_err().to_string().contains(session::STOPPED));
        assert!(started.elapsed().as_secs() < 4, "不用等前一个做完");
        let pause = async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            settings::save(&root, &Settings { concurrency: 1, paused: true, ..Default::default() }).unwrap();
        };
        let (error, ()) = tokio::join!(queued.run("001", Role::Developer, "再排队", &deny), pause);
        assert!(error.unwrap_err().to_string().contains("暂停"));
        assert_eq!(queued.events("run_started"), 0, "没有花额度");
    };
    let (done, ()) = tokio::join!(first, rest);
    done.unwrap();
}

/// 退回设计后重拆的任务编号相同，但不是同一个任务。
#[tokio::test]
async fn a_task_split_again_after_reopening_the_design_gets_a_new_session() {
    let mut f = fixture();
    let deny = Deny::default();
    let tasks = |title: &str| {
        for dir in [f.project.path.clone(), crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, "001")] {
            if dir.is_dir() {
                std::fs::create_dir_all(dir.join("docs/任务")).unwrap();
                let name = std::fs::read_dir(dir.join("docs/需求")).unwrap().flatten().map(|e| e.file_name()).find(|n| n.to_string_lossy().starts_with("001")).unwrap();
                std::fs::write(dir.join("docs/任务").join(name), format!("# 任务\n\n- [ ] 001-1 {title}\n")).unwrap();
                git(&dir, &["add", "-A"]);
                git(&dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--no-verify", "-m", "任务"]);
            }
        }
    };
    tasks("旧任务");
    f.fake("true");
    f.run("001-1", Role::Developer, "做", &deny).await.unwrap();
    let first = after(&f.args(), "--session-id").to_string();
    f.app.append_event("design_reopened", Some(&f.project.id), serde_json::json!({"requirement": "001"})).unwrap();
    let dir = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, "001");
    let name = std::fs::read_dir(dir.join("docs/任务")).unwrap().flatten().next().unwrap().path();
    std::fs::write(&name, "# 任务\n\n- [ ] 001-1 新任务\n").unwrap();
    git(&dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--no-verify", "-am", "重拆"]);
    f.run("001-1", Role::Developer, "做", &deny).await.unwrap();
    assert_ne!(after(&f.args(), "--session-id"), first);
    assert!(f.last_message().contains("001-1 新任务"), "{}", f.last_message());
}

/// 做完了但提交被仓库的检查拒绝：花的照记，下一次不重复算。
#[tokio::test]
async fn usage_of_a_run_whose_commit_was_refused_is_recorded() {
    let mut f = fixture();
    let hook = f.project.path.join(".githooks/commit-msg");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&f.project.path, &["config", "core.hooksPath", &hook.parent().unwrap().to_string_lossy()]);
    f.fake("mkdir -p src; echo x > src/a.py");
    f.run("001", Role::Developer, "做", &Deny::default()).await.unwrap_err();
    let failed = f.app.events().unwrap().events.into_iter().rev().find(|e| e.kind == "run_failed").unwrap();
    assert!(failed.data["output_tokens"].is_u64() && failed.data.get("session_total").is_some(), "{}", failed.data);
}
