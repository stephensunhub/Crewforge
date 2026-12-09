//! 自动推进：按编号推进到需要人为止、调用次数上限、不自动重试出过错的需求。假 CLI；git 和项目检查用真的。

use crewforge_engine::provider::claude::{AgentEvent, ApprovalRequest, Decision};
use crewforge_store::app::{AppData, Project};
use crewforge_studio::auto::{self, Config, Hosts, Next};
use crewforge_studio::flow::{self, Observer};
use crewforge_studio::role::Role;
use crewforge_studio::session::Approver;
use std::os::unix::fs::PermissionsExt;
use std::sync::Mutex;

struct Quiet;
impl Approver for Quiet {
    async fn ask(&self, _: Role, _: &ApprovalRequest, _: &str) -> Decision {
        Decision::Deny("不允许".into())
    }
}
impl Observer for Quiet {
    fn event(&self, _: Role, _: &AgentEvent) {}
    fn changed(&self) {}
}

#[derive(Default)]
struct Seen {
    started: Mutex<Vec<String>>,
    busy: bool,
}
impl Hosts for Seen {
    type Host = Quiet;
    fn begin(&self, requirement: &str) -> Option<Quiet> {
        self.started.lock().unwrap().push(requirement.into());
        (!self.busy).then_some(Quiet)
    }
    fn end(&self, _: &str, _: Quiet) {}
}

struct Fixture {
    tmp: tempfile::TempDir,
    app: AppData,
    project: Project,
}

const ARCHITECT: &str = "mkdir -p docs/设计; echo '# 退款' > docs/设计/001-需求0.md";
const TESTER: &str = "mkdir -p docs/用例 tests; printf '# 退款\\n\\n## C-退款-001 可退款\\n类型：集成　验证：自动　需求：001\\n\\n应当允许。\\n' > docs/用例/退款.md; printf '# C-退款-001\\n' > tests/test_refund.py";

async fn fixture(requirements: usize) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = AppData::open(tmp.path().join("data")).unwrap();
    let company = app.create_company("公司", "").unwrap();
    let project = app.create_project(&company.id, "商店", "算退款", &tmp.path().join("shop")).unwrap();
    for i in 0..requirements {
        flow::create_requirement(&project, &format!("需求{i}"), "M", "退款").await.unwrap();
    }
    Fixture { tmp, app, project }
}

impl Fixture {
    fn fake(&self, architect: &str) {
        let script = format!(
            "#!/bin/sh\nread -r line\necho '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"x\"}}'\n\
             case \"$*\" in\n*你是架构师*) {architect} ;;\n*你是测试*) {TESTER} ;;\nesac\n\
             echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"好\",\"usage\":{{}}}}'\n"
        );
        let path = self.tmp.path().join("fake");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let toml: String = Role::ALL.iter().map(|r| format!("[{}]\nprogram = \"{}\"\n", r.key(), path.display())).collect();
        std::fs::write(self.app.root().join("roles.toml"), toml).unwrap();
    }

    fn switch(&self, enabled: bool, max_calls: u32) {
        auto::set_config(self.app.root(), &self.project.id, Config { enabled, max_calls }).unwrap();
    }

    async fn run(&mut self, hosts: &Seen) -> auto::Stop {
        auto::run(&mut self.app, &self.project, hosts).await.unwrap()
    }

    fn status(&self, id: &str) -> String {
        flow::view(&self.app, &self.project, id).unwrap().summary.status
    }
}

#[tokio::test]
async fn runs_the_lowest_requirement_until_a_person_is_needed() {
    let mut f = fixture(2).await;
    f.fake(ARCHITECT);
    let hosts = Seen::default();
    assert_eq!(f.run(&hosts).await.reason, "自动推进已关闭");
    assert!(hosts.started.lock().unwrap().is_empty(), "开关默认关着");

    f.switch(true, 20);
    let stop = f.run(&hosts).await;
    assert_eq!((stop.requirement.as_str(), stop.reason.as_str(), stop.calls), ("001", "等你点继续：拆任务（相当于通过设计、用例和测试）", 3));
    assert_eq!((f.status("001"), f.status("002")), ("拆任务".to_string(), "设计".to_string()), "前一个没点继续，不跳到下一个");
    assert_eq!(auto::last_stop(&f.app, &f.project.id).unwrap().unwrap(), stop);
    assert_eq!(auto::enabled_projects(&f.app).unwrap().len(), 1);
}

#[tokio::test]
async fn the_call_limit_stops_before_the_next_call_and_is_not_retried_by_itself() {
    let mut f = fixture(1).await;
    f.fake(ARCHITECT);
    f.switch(true, 2);
    let stop = f.run(&Seen::default()).await;
    assert_eq!(stop.calls, 2);
    assert!(stop.reason.contains("2 次调用用完了"), "{}", stop.reason);
    assert_eq!(f.status("001"), "复核", "第三步没有开始");

    // 停下后不自己重来
    let hosts = Seen::default();
    let again = f.run(&hosts).await;
    assert!(again.reason.starts_with("上次停下了") && again.calls == 0, "{again:?}");
    assert!(hosts.started.lock().unwrap().is_empty());

    // 人点“继续”走完这一步后，下一次推进照常
    flow::advance(&mut f.app, &f.project, "001", &Quiet, &Quiet).await.unwrap();
    assert!(matches!(auto::next(&f.app, &f.project).unwrap(), Next::Wait { .. }));
}

#[tokio::test]
async fn failures_and_busy_requirements_stop_it() {
    let mut f = fixture(1).await;
    f.fake("true");
    f.switch(true, 0);
    let stop = f.run(&Seen::default()).await;
    assert!(stop.reason.contains("没有写设计"), "{}", stop.reason);
    assert_eq!(stop.calls, 1);

    let mut f = fixture(1).await;
    f.fake(ARCHITECT);
    f.switch(true, 0);
    let stop = f.run(&Seen { busy: true, ..Default::default() }).await;
    assert_eq!((stop.reason.as_str(), stop.calls), ("这个需求正在别处执行，或被终端接管", 0));
}
