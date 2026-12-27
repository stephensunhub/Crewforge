//! 单元测试由 Crewforge 直接驱动：列出、单独跑、逐条记结果，架构师起草清单，验证过才写进项目。
//! 假 CLI、假 mvnw；git、python 用真的。

use crewforge_engine::provider::claude::{AgentEvent, ApprovalRequest, Decision};
use crewforge_store::app::{AppData, Project};
use crewforge_studio::flow::Observer;
use crewforge_studio::role::Role;
use crewforge_studio::session::Approver;
use crewforge_studio::unit::{self, Pick, TestView};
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
    std::fs::write(&path, content).unwrap();
    if content.starts_with("#!") {
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn commit(dir: &Path) {
    git(dir, &["add", "-A"]);
    git(dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--no-verify", "-m", "夹具"]);
}

/// 假的 maven：按 -Dtest 选的类和方法写 surefire 报告。方法名带 bad 的失败，带 flaky 的重跑后通过。
/// 每次收到的参数和密码记下来，验证命令拼得对、密码传到了。
const MVNW: &str = r##"#!/usr/bin/env python3
import os, re, sys, glob
args = dict(a[2:].split('=', 1) for a in sys.argv[1:] if a.startswith('-D') and '=' in a)
module = sys.argv[sys.argv.index('-pl') + 1] if '-pl' in sys.argv else '.'
open('calls.log', 'a').write(' '.join(sys.argv[1:]) + ' pw=' + os.environ.get('DB_PASSWORD', '') + '\n')
if os.path.exists('broken'):
    print('[ERROR] COMPILATION ERROR : missing symbol'); sys.exit(1)
code = 0
picks = [p for p in args['test'].split(',') if not p.startswith('!')]
skip = [p[1:] for p in args['test'].split(',') if p.startswith('!')]
for p in picks:
    cls, _, only = p.partition('#')
    path = f"{module}/src/test/java/{cls.replace('.', '/')}.java"
    if not os.path.exists(path): continue
    out = ''
    for m in re.findall(r'@Test\s+void (\w+)', open(path).read()):
        if only and m not in only.split('+') or f"{cls.split('.')[-1]}#{m}" in skip: continue
        inner = ''
        if 'bad' in m: inner = '<failure message="expected 4 but was 2, pw ' + os.environ.get('DB_PASSWORD', '') + '">at line 12</failure>'; code = 1
        if 'flaky' in m: inner = '<flakyFailure message="first try"/>' if 'surefire.rerunFailingTestsCount' in args else '<failure message="first try"/>'
        out += f'<testcase name="{m}(Path)" classname="{cls}" time="0.012">{inner}</testcase>'
    if out:
        os.makedirs(f'{module}/target/surefire-reports', exist_ok=True)
        open(f'{module}/target/surefire-reports/TEST-{cls}.xml', 'w').write(f'<testsuite>{out}</testsuite>')
if code: print('[ERROR]   demo.OrderTest.bad:12 expected 4 but was 2')
sys.exit(code)
"##;

fn class(name: &str, tests: &[&str]) -> String {
    let body: String = tests.iter().map(|t| format!("    @Test\n    void {t}(Path dir) {{ }}\n")).collect();
    format!("package demo;\n\nclass {name} {{\n{body}}}\n")
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = AppData::open(tmp.path().join("data")).unwrap();
    let company = app.create_company("公司", "").unwrap();
    let project = app.create_project(&company.id, "商店", "算退款", &tmp.path().join("shop")).unwrap();
    let dir = &project.path;
    write(dir, "pom.xml", "<project><modules><module>order</module><module>common</module></modules></project>");
    write(dir, "order/pom.xml", "<project><artifactId>order</artifactId><dependency><artifactId>common</artifactId></dependency></project>");
    write(dir, "common/pom.xml", "<project><artifactId>common</artifactId></project>");
    write(dir, "order/src/test/java/demo/OrderTest.java", &class("OrderTest", &["ok", "bad", "known"]));
    write(dir, "order/src/test/java/demo/BackupTest.java", &class("BackupTest", &["flaky"]));
    write(dir, "order/src/test/java/demo/SpeedBenchmark.java", &class("SpeedBenchmark", &["slow"]));
    write(dir, "common/src/test/java/demo/MathTest.java", &class("MathTest", &["add"]));
    write(dir, "common/src/main/java/demo/Math.java", "class Math {}\n");
    write(dir, "mvnw", MVNW);
    write(dir, "scripts/unit", "#!/bin/sh\nset -eu\nmvn test\n");
    write(dir, ".gitignore", "target/\ncalls.log\nbroken\n");
    let gates = std::fs::read_to_string(dir.join("quality-gates.json")).unwrap();
    let mut gates: serde_json::Value = serde_json::from_str(&gates).unwrap();
    gates["skips"] = serde_json::json!([{"path": "order/src/test/java/demo/BackupTest.java", "reason": "偶发", "owner": "提出人", "until": "2099-01-01"}, {"path": "order/src/test/java/demo/OrderTest.java", "reason": "known 偶发", "owner": "提出人", "until": "2099-01-01"}]);
    write(dir, "quality-gates.json", &gates.to_string());
    commit(dir);
    Fixture { tmp, app, project }
}

fn maven() -> serde_json::Value {
    serde_json::json!({
        "from": {"script": "scripts/unit"},
        "env": [{"name": "DB_PASSWORD", "command": "echo s3cret-pw", "secret": true}],
        "suites": [{"name": "后端", "framework": "maven", "args": ["-o"], "exclude": ["OrderTest#known"], "retry": {"BackupTest": 2}}, {"name": "手机", "framework": "flutter"}]
    })
}

impl Fixture {
    /// 架构师每次按顺序回复下一段。
    fn architect(&self, replies: &[String]) {
        for (n, r) in replies.iter().enumerate() {
            let line = serde_json::json!({"type": "result", "subtype": "success", "is_error": false, "result": r, "usage": {}}).to_string();
            std::fs::write(self.tmp.path().join(format!("reply-{}", n + 1)), line + "\n").unwrap();
        }
        let _ = std::fs::remove_file(self.tmp.path().join("count"));
        let t = self.tmp.path().display();
        let script = format!("#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" >> '{t}/asked'\nn=$(($(cat '{t}/count' 2>/dev/null || echo 0)+1)); echo $n > '{t}/count'\necho '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"x\"}}'\ncat '{t}/reply-'$n\n");
        write(self.tmp.path(), "fake", &script);
        let toml: String = Role::ALL.iter().map(|r| format!("[{}]\nprogram = \"{}\"\n", r.key(), self.tmp.path().join("fake").display())).collect();
        std::fs::write(self.app.root().join("roles.toml"), toml).unwrap();
    }

    async fn enabled(manifest: serde_json::Value) -> Fixture {
        let mut f = fixture();
        let reply = format!("整理好了。\n```json\n{manifest}\n```");
        f.architect(&[reply.clone(), reply]);
        unit::draft(&mut f.app, &f.project, "", &Deny, &Quiet).await.unwrap();
        unit::enable(&mut f.app, &f.project, &Quiet).await.unwrap();
        f
    }

    async fn run(&mut self, module: &str, group: &str, name: &str) -> anyhow::Result<()> {
        let pick = Pick { suite: "后端".into(), module: module.into(), group: group.into(), name: name.into(), ..Default::default() };
        unit::run(&mut self.app, &self.project, &pick, &Quiet).await
    }

    async fn test(&self, group: &str, name: &str) -> TestView {
        let view = unit::view(&self.app, &self.project).await.unwrap();
        view.suites.iter().flat_map(|s| &s.modules).flat_map(|m| &m.groups).find(|g| g.group == group).unwrap().tests.iter().find(|t| t.name == name).unwrap().clone()
    }

    async fn last(&self) -> unit::Last {
        unit::view(&self.app, &self.project).await.unwrap().last.unwrap()
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.project.path.join("calls.log")).unwrap_or_default().lines().map(str::to_string).collect()
    }
}

/// 起草 → 确认 → 自动验证 → 写进项目并提交；不合格的清单退回架构师，不给人看半成品。
#[tokio::test]
async fn the_architect_drafts_and_it_is_verified_before_it_is_written() {
    let mut f = fixture();
    let mut bad = maven();
    bad["suites"][0]["exclude"] = serde_json::json!(["MathTest"]);
    f.architect(&["整理好了，但忘了代码块".into(), format!("```json\n{bad}\n```"), format!("```json\n{}\n```", maven()), format!("```json\n{}\n```", maven())]);
    unit::draft(&mut f.app, &f.project, "", &Deny, &Quiet).await.unwrap();
    let asked = std::fs::read_to_string(f.tmp.path().join("asked")).unwrap();
    assert!(asked.contains("没有 ```json 代码块") && asked.contains("MathTest 没有在 quality-gates.json 的 skips 里登记"), "{asked}");
    let view = unit::view(&f.app, &f.project).await.unwrap();
    assert!(!view.ready && view.draft.is_some() && view.error.is_empty(), "{:?}", view.error);
    assert_eq!(view.compared, Some(Default::default()), "两份一致，不用再核对");
    assert!(!f.project.path.join("unit-tests.json").exists(), "确认之前不写");

    // 编译不过：验证没通过，不写，草稿还在
    write(&f.project.path, "broken", "");
    let error = format!("{:#}", unit::enable(&mut f.app, &f.project, &Quiet).await.unwrap_err());
    assert!(error.contains("验证没通过") && error.contains("COMPILATION ERROR"), "{error}");
    let view = unit::view(&f.app, &f.project).await.unwrap();
    assert!(!view.ready && view.draft.is_some() && view.error.contains("COMPILATION"));
    std::fs::remove_file(f.project.path.join("broken")).unwrap();

    // 项目自己的提交检查不让提交：还原，不留半成品
    let hook = f.project.path.join(".git/hooks-test");
    write(&hook, "pre-commit", "#!/bin/sh\necho 不让提交 >&2\nexit 1\n");
    let hooks = git(&f.project.path, &["config", "--get", "core.hooksPath"]);
    git(&f.project.path, &["config", "core.hooksPath", &hook.display().to_string()]);
    let error = format!("{:#}", unit::enable(&mut f.app, &f.project, &Quiet).await.unwrap_err());
    assert!(error.contains("已还原") && error.contains("不让提交"), "{error}");
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]), "");
    git(&f.project.path, &["config", "core.hooksPath", &hooks]);

    unit::enable(&mut f.app, &f.project, &Quiet).await.unwrap();
    let view = unit::view(&f.app, &f.project).await.unwrap();
    assert!(view.ready && view.draft.is_none() && view.error.is_empty() && view.script_changed.is_empty());
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]), "", "写好并提交了");
    assert!(git(&f.project.path, &["log", "-1", "--format=%B"]).contains("Co-Authored-By"));
    let text = std::fs::read_to_string(f.project.path.join("unit-tests.json")).unwrap();
    assert!(!text.contains("s3cret-pw\"") || text.contains("echo s3cret-pw"), "只写取法");
    write(&f.project.path, "scripts/unit", "#!/bin/sh\nset -eu\nmvn verify\n");
    assert_eq!(unit::view(&f.app, &f.project).await.unwrap().script_changed, "scripts/unit", "脚本改了要提示");
}

/// 不用先跑就能列出来；一条、一个文件、一个模块都能单独跑，逐条记下结果。
#[tokio::test]
async fn one_test_one_file_or_one_module_can_be_run() {
    let mut f = Fixture::enabled(maven()).await;
    let view = unit::view(&f.app, &f.project).await.unwrap();
    let names: Vec<(String, Vec<String>)> = view.suites[0].modules.iter().map(|m| (m.module.clone(), m.groups.iter().map(|g| g.group.clone()).collect())).collect();
    assert_eq!(names, [("common".into(), vec!["demo.MathTest".into()]), ("order".into(), vec!["demo.BackupTest".into(), "demo.OrderTest".into()])], "基准测试不算");
    assert!(!view.suites[1].supported && view.suites[1].modules.is_empty(), "还不支持的列出来，不能跑");
    let _ = std::fs::remove_file(f.project.path.join("calls.log"));

    f.run("order", "demo.OrderTest", "ok").await.unwrap();
    assert_eq!(f.calls(), ["-B -o test -pl order -am -Dtest=demo.OrderTest#ok -Dsurefire.failIfNoSpecifiedTests=false pw=s3cret-pw"]);
    let t = f.test("demo.OrderTest", "ok").await;
    assert!(t.result == "通过" && t.at > 0 && t.ms == 12 && !t.stale, "{t:?}");
    assert_eq!(f.test("demo.OrderTest", "bad").await.result, "", "没跑的不受影响");
    assert!(f.last().await.ok);

    f.run("order", "demo.OrderTest", "").await.unwrap();
    let last = f.last().await;
    assert_eq!((last.ok, last.summary.as_str()), (false, "OrderTest：通过 1，失败 1"));
    assert!(last.detail.contains("expected 4 but was 2"));
    let bad = f.test("demo.OrderTest", "bad").await;
    assert!(bad.result == "失败" && bad.message.contains("at line 12") && bad.message.contains("pw ***"), "密码遮掉：{bad:?}");
    let known = f.test("demo.OrderTest", "known").await;
    assert!(known.excluded && known.result.is_empty(), "登记过的跑整个文件时跳过");
    f.run("order", "demo.OrderTest", "known").await.unwrap();
    assert_eq!(f.test("demo.OrderTest", "known").await.result, "通过", "指名要跑就跑");

    // 模块：登记了重跑的类单独跑，重跑过才通过的标出来
    let _ = std::fs::remove_file(f.project.path.join("calls.log"));
    f.run("order", "", "").await.unwrap();
    let calls = f.calls();
    assert_eq!(calls.len(), 2);
    assert!(calls[0].contains("-Dtest=demo.OrderTest,!OrderTest#known") && !calls[0].contains("rerun"), "{calls:?}");
    assert!(calls[1].contains("-Dtest=demo.BackupTest ") && calls[1].contains("rerunFailingTestsCount=2"), "{calls:?}");
    assert_eq!(f.test("demo.BackupTest", "flaky").await.result, "重跑后通过");
    assert_eq!(f.last().await.summary, "order：通过 2，失败 1，其中重跑后才通过 1");
    for file in ["events.jsonl"] {
        let text = std::fs::read_to_string(f.app.root().join(file)).unwrap();
        assert!(!text.replace("echo s3cret-pw", "").contains("s3cret-pw"), "密码不进记录");
    }

    // 依赖的模块改了，结果就算过时；删掉的测试重跑后不再列
    std::thread::sleep(std::time::Duration::from_millis(20));
    write(&f.project.path, "common/src/main/java/demo/Math.java", "class Math { int x; }\n");
    assert!(f.test("demo.OrderTest", "ok").await.stale);
    write(&f.project.path, "order/src/test/java/demo/OrderTest.java", &class("OrderTest", &["ok"]));
    f.run("order", "demo.OrderTest", "").await.unwrap();
    let view = unit::view(&f.app, &f.project).await.unwrap();
    let order = view.suites[0].modules[1].groups.iter().find(|g| g.group == "demo.OrderTest").unwrap();
    assert_eq!(order.tests.iter().map(|t| (t.name.as_str(), t.stale)).collect::<Vec<_>>(), [("ok", false)]);
}

/// 没跑到、编译不过、取不到密码：都说清楚，不能显示通过，也不抹掉上次的结果。
#[tokio::test]
async fn nothing_that_did_not_run_counts_as_passed() {
    let mut f = Fixture::enabled(maven()).await;
    f.run("order", "demo.OrderTest", "ok").await.unwrap();
    f.run("order", "demo.OrderTest", "nope").await.unwrap();
    let last = f.last().await;
    assert!(!last.ok && last.summary.contains("一条都没跑到"), "{last:?}");
    write(&f.project.path, "broken", "");
    f.run("order", "demo.OrderTest", "ok").await.unwrap();
    let last = f.last().await;
    assert!(!last.ok && last.summary.contains("编译没通过") && last.detail.contains("COMPILATION ERROR"), "{last:?}");
    assert_eq!(f.test("demo.OrderTest", "ok").await.result, "通过", "上次的结果还在");

    let text = std::fs::read_to_string(f.project.path.join("unit-tests.json")).unwrap();
    write(&f.project.path, "unit-tests.json", &text.replace("echo s3cret-pw", "echo 'Error response from daemon: No such container: mysql'; exit 1"));
    let error = f.run("order", "demo.OrderTest", "ok").await.unwrap_err().to_string();
    assert!(error.contains("要先启动 Docker 容器 mysql"), "{error}");
}

/// 没有内置配方的框架：在清单里写怎么列、怎么跑、怎么认结果就能用，不改 Crewforge。名字里有空格和引号也没事。
#[tokio::test]
async fn other_frameworks_work_from_the_manifest_alone() {
    let runner = r##"#!/usr/bin/env python3
import sys
tests = [('a.demo', "it's ok"), ('a.demo', 'fails'), ('b.demo', 'later')]
if sys.argv[1] == 'list':
    [print(f'{g} :: {n}') for g, n in tests]
else:
    bad = 0
    for g, n in tests:
        if g == sys.argv[2] and (len(sys.argv) < 4 or n == sys.argv[3]):
            r = 'FAILED' if n == 'fails' else 'ok'; bad |= r == 'FAILED'
            print(f'test {n} ... {r}')
    sys.exit(bad)
"##;
    let mut f = fixture();
    write(&f.project.path, "runner", runner);
    commit(&f.project.path);
    let manifest = serde_json::json!({"suites": [{
        "name": "后端", "list": {"command": ["./runner", "list"], "pattern": "^(?P<group>\\S+) :: (?P<name>.+)$"},
        "one": ["./runner", "run", "{group}", "{name}"], "group": ["./runner", "run", "{group}"],
        "results": {"pattern": "^test (?P<name>.+) \\.\\.\\. (?P<result>\\w+)$", "passed": ["ok"], "skipped": ["ignored"]}
    }]});
    let reply = format!("```json\n{manifest}\n```");
    f.architect(&[reply.clone(), reply]);
    unit::draft(&mut f.app, &f.project, "", &Deny, &Quiet).await.unwrap();
    unit::enable(&mut f.app, &f.project, &Quiet).await.unwrap();
    f.run("", "a.demo", "it's ok").await.unwrap();
    assert_eq!(f.test("a.demo", "it's ok").await.result, "通过");
    f.run("", "a.demo", "").await.unwrap();
    assert_eq!(f.last().await.summary, "demo：通过 1，失败 1");
    assert_eq!(f.test("a.demo", "fails").await.result, "失败");
    assert_eq!(f.test("b.demo", "later").await.result, "");
}

/// 架构师漏了一套测试、一步检查：测试独立写的那份比出来，架构师回到脚本核对后补上。测试不知道已经有一份。
#[tokio::test]
async fn a_second_independent_draft_catches_what_the_architect_missed() {
    let mut f = fixture();
    let mut full = maven();
    full["checks"] = serde_json::json!([{"name": "守卫自测", "command": "scripts/test-guard.sh"}]);
    let mut short = maven();
    short["suites"].as_array_mut().unwrap().pop();
    let reply = |text: &str, m: &serde_json::Value| format!("{text}\n```json\n{m}\n```");
    f.architect(&[reply("好了", &short), reply("独立写的", &full), reply("网页那套我漏了，脚本第 3 行有；守卫自测不是测试，不用写", &maven())]);
    unit::draft(&mut f.app, &f.project, "", &Deny, &Quiet).await.unwrap();
    let asked: Vec<String> = std::fs::read_to_string(f.tmp.path().join("asked")).unwrap().lines().map(str::to_string).collect();
    assert_eq!(asked.len(), 3);
    let task = asked[1].split("# 这次要做的").nth(1).unwrap();
    assert!(!task.contains("架构师") && !task.contains("另一份"), "不告诉测试已经有一份：{task}");
    assert!(asked[2].contains("“手机”（flutter，目录 .）：只有测试写了") && asked[2].contains("守卫自测"), "{}", asked[2]);
    let roles: Vec<String> = f.app.events().unwrap().events.into_iter().filter(|e| e.kind == "run_started").map(|e| e.data["role"].as_str().unwrap().to_string()).collect();
    assert_eq!(roles, ["architect", "tester", "architect"]);
    let view = unit::view(&f.app, &f.project).await.unwrap();
    let compared = view.compared.unwrap();
    assert_eq!(view.draft.unwrap().suites.len(), 2, "漏的补上了");
    assert!(compared.left.len() == 1 && compared.left[0].contains("守卫自测") && compared.left[0].contains("只有测试写了"), "还不一致的留给人看：{compared:?}");
    assert!(compared.explained.contains("脚本第 3 行") && !compared.explained.contains("```"));

    // 测试那份交不出来：说清楚没比对过，不当成一致
    f.architect(&[reply("好了", &full), "不会写".into(), "不会写".into(), "不会写".into()]);
    unit::draft(&mut f.app, &f.project, "", &Deny, &Quiet).await.unwrap();
    let compared = unit::view(&f.app, &f.project).await.unwrap().compared.unwrap();
    assert!(compared.missing.contains("测试写了 3 次"), "{compared:?}");
}

/// 用项目自己的命令跑整套：每条的结果也更新，不只有总数；半路停下、没跑到的不动。
#[tokio::test]
async fn a_whole_run_updates_every_test() {
    use crewforge_studio::cases;
    let mut f = Fixture::enabled(maven()).await;
    f.run("common", "demo.MathTest", "add").await.unwrap();
    let before = f.test("demo.MathTest", "add").await;
    let wire = |command: &str| {
        let path = f.project.path.join("quality-gates.json");
        let mut gates: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        gates["gates"]["unit"] = serde_json::json!({"status": "已接入", "command": command, "count_pattern": "Tests run: (\\d+)"});
        std::fs::write(path, gates.to_string()).unwrap();
    };
    wire("DB_PASSWORD=s3cret-pw ./mvnw -B -o test -pl order -am -Dtest=demo.OrderTest -Dsurefire.failIfNoSpecifiedTests=false");
    cases::run(&mut f.app, &f.project, &cases::Scope::All, &Quiet).await.unwrap();
    assert_eq!(f.test("demo.OrderTest", "ok").await.result, "通过");
    let bad = f.test("demo.OrderTest", "bad").await;
    assert!(bad.result == "失败" && bad.message.contains("pw ***") && !bad.message.contains("s3cret-pw"), "{bad:?}");
    assert_eq!(f.test("demo.BackupTest", "flaky").await.result, "", "命令没跑到的不算");
    assert_eq!(f.test("demo.MathTest", "add").await.at, before.at, "以前的报告不当成这次的");
}

/// 假的 vitest：测试写在 `*.test.ts` 里，一行一条 `外层 > 测试 = 结果`。JSON 的样子照 4.1 和 5.1 的真实输出。
const VITEST: &str = r##"#!/usr/bin/env python3
import json, os, re, sys, glob
args = sys.argv[1:]
open('vitest.log', 'a').write(json.dumps(args, ensure_ascii=False) + '\n')
opt = lambda k: next((a.split('=', 1)[1] for a in args if a.startswith(k + '=')), None)
tests = []
for f in sorted(glob.glob('src/**/*.test.ts', recursive=True)):
    for l in open(f):
        name, _, result = l.strip().rpartition(' = ')
        tests.append((os.path.realpath(f), name, result))
if args[0] == 'list':
    if '--help' in args:
        print('  --staticParse   Parse files statically (default: true)'); sys.exit(0)
    if '--no-static-parse' not in args: tests = tests[:1]
    json.dump([dict(name=n, file=f) for f, n, _ in tests], open(opt('--json'), 'w')); sys.exit(0)
want = args[args.index('-t') + 1] if '-t' in args else ''
files = [a for a in args[1:] if a.endswith('.test.ts')]
out, code = {}, 0
for f, name, result in tests:
    if files and not any(x in f for x in files): continue
    if result == 'load-error':
        print(f'FAIL  {f}\nError: Cannot find module x'); code = 1; out[f] = []; continue
    if not re.search(want, name.replace(' > ', ' ')): result = 'skipped'
    if result == 'failed': code = 1
    parts = name.split(' > ')
    out.setdefault(f, []).append(dict(ancestorTitles=parts[:-1], title=parts[-1], status=result, duration=3.7, failureMessages=['AssertionError: expected 1 to be 2'] if result == 'failed' else []))
json.dump(dict(testResults=[dict(name=f, assertionResults=a) for f, a in out.items()]), open(opt('--outputFile.json'), 'w'))
sys.exit(code)
"##;

/// 网页测试：列得全，单独跑一条、一个文件、全部；没选中的不算跳过；跑整套后每条也更新。
#[tokio::test]
async fn vitest_tests_can_be_seen_and_run_one_by_one() {
    use crewforge_studio::cases;
    let mut f = fixture();
    let web = f.project.path.join("web/app");
    write(&f.project.path, ".gitignore", "target/\n*.log\nnode_modules/\nbroken\n");
    // 依赖装在上级目录
    write(&f.project.path, "web/node_modules/.bin/vitest", VITEST);
    write(&web, "src/a.test.ts", "金额 > 加法 (a + b)? = passed\n金额 > 减法 1/2 = failed\n顶层 = passed\n");
    write(&web, "src/lib/src/a.test.ts", "金额 > 加法 (a + b)? = passed\n");
    let manifest = serde_json::json!({"from": {"script": "scripts/unit"}, "suites": [{"name": "网页", "framework": "vitest", "dir": "web/app"}]}).to_string();
    write(&f.project.path, "unit-tests.json", &manifest);
    commit(&f.project.path);
    unit::refresh(&f.app, &f.project, "").await.unwrap();
    let all = |v: &unit::View| v.suites[0].modules.iter().flat_map(|m| &m.groups).flat_map(|g| g.tests.iter().map(|t| (g.group.clone(), t.name.clone(), t.result.clone()))).collect::<Vec<_>>();
    let row = |g: &str, n: &str, r: &str| (g.to_string(), n.to_string(), r.to_string());
    let view = unit::view(&f.app, &f.project).await.unwrap();
    assert_eq!(all(&view), [row("src/a.test.ts", "金额 > 加法 (a + b)?", ""), row("src/a.test.ts", "金额 > 减法 1/2", ""), row("src/a.test.ts", "顶层", ""), row("src/lib/src/a.test.ts", "金额 > 加法 (a + b)?", "")], "{}", view.suites[0].error);

    let pick = |group: &str, name: &str| Pick { suite: "网页".into(), module: String::new(), group: group.into(), name: name.into(), ..Default::default() };
    unit::run(&mut f.app, &f.project, &pick("src/a.test.ts", "金额 > 加法 (a + b)?"), &Quiet).await.unwrap();
    let view = unit::view(&f.app, &f.project).await.unwrap();
    assert_eq!(all(&view).iter().map(|t| t.2.as_str()).collect::<Vec<_>>(), ["通过", "", "", ""], "没选中的、路径相近的别的文件都不算");
    assert_eq!(view.last.unwrap().summary, "a.test.ts#金额 > 加法 (a + b)?：通过 1，失败 0");

    unit::run(&mut f.app, &f.project, &pick("src/a.test.ts", ""), &Quiet).await.unwrap();
    let view = unit::view(&f.app, &f.project).await.unwrap();
    assert_eq!(all(&view).iter().map(|t| t.2.as_str()).collect::<Vec<_>>(), ["通过", "失败", "通过", ""]);
    assert!(view.suites[0].modules[0].groups[0].tests[1].message.contains("expected 1 to be 2"));

    // 有的文件加载不了：别的照记，写明原因，不能算通过
    write(&web, "src/z.test.ts", "x = load-error\n");
    unit::run(&mut f.app, &f.project, &pick("", ""), &Quiet).await.unwrap();
    let last = f.last().await;
    assert!(!last.ok && last.detail.contains("Cannot find module x"), "{last:?}");
    std::fs::remove_file(web.join("src/z.test.ts")).unwrap();
    write(&web, "src/z.test.ts", "x = load-error\n");
    write(&web, "src/a.test.ts", "顶层 = passed\n");
    let gates = f.project.path.join("quality-gates.json");
    let mut g: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&gates).unwrap()).unwrap();
    g["gates"]["unit"] = serde_json::json!({"status": "已接入", "command": "echo 'Tests run: 2'", "count_pattern": "Tests run: (\\d+)"});
    std::fs::write(gates, g.to_string()).unwrap();
    let error = format!("{:#}", cases::run(&mut f.app, &f.project, &cases::Scope::All, &Quiet).await.unwrap_err());
    assert!(error.contains("网页") && error.contains("Cannot find module x"), "没取全要说：{error}");
    assert!(cases::view(&f.app, &f.project).unwrap().unit_last.unwrap().ok, "整套自己的结果不受影响");
    std::fs::remove_file(web.join("src/z.test.ts")).unwrap();
    cases::run(&mut f.app, &f.project, &cases::Scope::All, &Quiet).await.unwrap();
    unit::refresh(&f.app, &f.project, "").await.unwrap();
    assert_eq!(all(&unit::view(&f.app, &f.project).await.unwrap()), [row("src/a.test.ts", "顶层", "通过"), row("src/lib/src/a.test.ts", "金额 > 加法 (a + b)?", "通过")], "删掉的不留");

    // 直接放在测试目录下的文件，名字不能只剩后缀
    write(&web, "src/a.test.ts", "顶层 = passed\n");
    let _ = unit::run(&mut f.app, &f.project, &pick("top.test.mjs", ""), &Quiet).await;
    assert!(f.last().await.summary.starts_with("top.test.mjs"), "{:?}", f.last().await);

    // 登记过跳过的
    let suite = serde_json::json!({"suites": [{"name": "网页", "framework": "vitest", "dir": "web/app", "exclude": ["src/a.test.ts#金额 > 慢"]}]}).to_string();
    write(&f.project.path, "unit-tests.json", &suite);
    write(&web, "src/a.test.ts", "金额 > 慢 = failed\n金额 > 快 = passed\n");
    unit::run(&mut f.app, &f.project, &pick("", ""), &Quiet).await.unwrap();
    assert_eq!(f.last().await.summary, "网页：通过 2，失败 0");
}

/// 只跑没通过的、只跑改动影响到的：几处合在一次点击里，命令尽量少，没挑中的不跑。
#[tokio::test]
async fn only_failed_or_only_affected_tests_can_be_run() {
    use unit::Only;
    let mut manifest = maven();
    manifest["suites"][1] = serde_json::json!({"name": "网页", "framework": "vitest", "dir": "web"});
    let mut f = fixture();
    let web = f.project.path.join("web");
    write(&f.project.path, ".gitignore", "target/\n*.log\nnode_modules/\nbroken\n");
    write(&web, "node_modules/.bin/vitest", VITEST);
    write(&web, "src/a.test.ts", "甲 = passed\n乙 = failed\n丙 = failed\n");
    write(&web, "src/b.test.ts", "丁 = passed\n");
    write(&f.project.path, "order/src/test/java/demo/MoreTest.java", &class("MoreTest", &["bad1", "bad2", "fine"]));
    write(&f.project.path, "unit-tests.json", &manifest.to_string());
    commit(&f.project.path);
    let only = |o: Only| Pick { only: Some(o), ..Default::default() };
    let web_calls = |f: &Fixture| std::fs::read_to_string(f.project.path.join("web/vitest.log")).unwrap_or_default().lines().filter(|l| l.starts_with("[\"run")).map(str::to_string).collect::<Vec<_>>();
    let reset = |f: &Fixture| for x in ["calls.log", "web/vitest.log"] { let _ = std::fs::remove_file(f.project.path.join(x)); };

    // 都没跑过：等于跑全部，每个模块一次（登记了重跑的类另算）
    unit::run(&mut f.app, &f.project, &only(Only::Changed), &Quiet).await.unwrap();
    assert_eq!(f.last().await.summary, "改动影响到的和没跑过的 11 条：通过 6，失败 5，其中重跑后才通过 1");
    assert_eq!((f.calls().len(), web_calls(&f).len()), (3, 1), "{:?}", f.calls());
    assert!(unit::run(&mut f.app, &f.project, &only(Only::Changed), &Quiet).await.unwrap_err().to_string().contains("现在没有要跑的"));

    reset(&f);
    unit::run(&mut f.app, &f.project, &only(Only::Failed), &Quiet).await.unwrap();
    assert_eq!(f.last().await.summary, "没通过的 5 条：通过 0，失败 5");
    let calls = f.calls();
    assert!(calls.len() == 1 && calls[0].contains("-Dtest=demo.MoreTest#bad1+bad2,demo.OrderTest#bad "), "{calls:?}");
    assert!(web_calls(&f).len() == 1 && web_calls(&f)[0].contains("^(乙|丙)$"), "{:?}", web_calls(&f));

    // 改好一条、删掉一条：结果跟着变，删掉的不再列
    write(&f.project.path, "order/src/test/java/demo/MoreTest.java", &class("MoreTest", &["bad1", "fine"]));
    write(&web, "src/a.test.ts", "甲 = passed\n乙 = passed\n丙 = failed\n");
    unit::run(&mut f.app, &f.project, &only(Only::Failed), &Quiet).await.unwrap();
    assert_eq!(f.last().await.summary, "没通过的 5 条：通过 1，失败 3");
    let view = unit::view(&f.app, &f.project).await.unwrap();
    let more = view.suites[0].modules[1].groups.iter().find(|g| g.group == "demo.MoreTest").unwrap();
    assert_eq!(more.tests.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["bad1", "fine"]);

    // 改了 common：common 和用到它的 order 都要跑，网页不用；登记过跳过的 known 不算
    unit::run(&mut f.app, &f.project, &only(Only::Changed), &Quiet).await.unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    write(&f.project.path, "common/src/main/java/demo/Math.java", "class Math { int y; }\n");
    reset(&f);
    unit::run(&mut f.app, &f.project, &only(Only::Changed), &Quiet).await.unwrap();
    assert_eq!(f.last().await.summary, "改动影响到的和没跑过的 6 条：通过 4，失败 2，其中重跑后才通过 1");
    assert!(web_calls(&f).is_empty() && f.calls().iter().any(|c| c.contains("-pl common")) && f.calls().iter().any(|c| c.contains("-pl order")));

    // 编译不过：写明，已有的结果不动
    write(&f.project.path, "broken", "");
    unit::run(&mut f.app, &f.project, &only(Only::Failed), &Quiet).await.unwrap();
    let last = f.last().await;
    assert!(!last.ok && last.summary.contains("编译没通过"), "{last:?}");
    assert_eq!(f.test("demo.OrderTest", "bad").await.result, "失败");
}

/// 依赖没装、列不出来的那一套不能悄悄漏掉：装好再跑。
#[tokio::test]
async fn a_suite_that_could_not_be_listed_is_not_left_out() {
    let mut f = fixture();
    let web = f.project.path.join("web");
    write(&f.project.path, ".gitignore", "*.log\nnode_modules/\n");
    write(&web, "tool", VITEST);
    write(&web, "src/a.test.ts", "甲 = passed\n乙 = failed\n");
    let prepare = "mkdir -p node_modules/.bin && cp tool node_modules/.bin/vitest";
    write(&f.project.path, "unit-tests.json", &serde_json::json!({"suites": [{"name": "网页", "framework": "vitest", "dir": "web", "prepare": [prepare]}]}).to_string());
    commit(&f.project.path);
    unit::refresh(&f.app, &f.project, "").await.unwrap();
    assert!(unit::view(&f.app, &f.project).await.unwrap().suites[0].error.contains("还没有装 vitest"));
    unit::run(&mut f.app, &f.project, &Pick { only: Some(unit::Only::Changed), ..Default::default() }, &Quiet).await.unwrap();
    assert_eq!(f.last().await.summary, "改动影响到的和没跑过的：通过 1，失败 1");
    let view = unit::view(&f.app, &f.project).await.unwrap();
    assert!(view.suites[0].error.is_empty() && view.suites[0].modules[0].groups[0].tests.len() == 2, "{}", view.suites[0].error);
}

/// 需求的工作区：只算这个需求改到的模块（连同用到它的），别的沿用主目录的结果；两边的结果各记各的。
#[tokio::test]
async fn a_requirement_runs_only_what_it_touched_in_its_own_worktree() {
    use unit::Only;
    let mut manifest = maven();
    manifest["suites"][1] = serde_json::json!({"name": "网页", "framework": "vitest", "dir": "web", "prepare": ["mkdir -p node_modules/.bin && cp tool node_modules/.bin/vitest"]});
    let mut f = fixture();
    write(&f.project.path, ".gitignore", "target/\n*.log\nnode_modules/\nbroken\n");
    write(&f.project.path, "web/tool", VITEST);
    write(&f.project.path, "web/src/a.test.ts", "甲 = passed\n");
    // 没有别的模块用到的
    write(&f.project.path, "pom.xml", "<project><modules><module>order</module><module>common</module><module>tools</module></modules></project>");
    write(&f.project.path, "tools/pom.xml", "<project><artifactId>tools</artifactId></project>");
    write(&f.project.path, "tools/src/test/java/demo/ToolTest.java", &class("ToolTest", &["cut"]));
    write(&f.project.path, "unit-tests.json", &manifest.to_string());
    commit(&f.project.path);
    crewforge_studio::flow::create_requirement(&f.project, "退款", "M", "能退款").await.unwrap();
    let main = |o: Only| Pick { only: Some(o), ..Default::default() };
    let here = |o: Only| Pick { only: Some(o), workspace: "001".into(), ..Default::default() };
    unit::run(&mut f.app, &f.project, &main(Only::Changed), &Quiet).await.unwrap();
    assert!(unit::places(&f.app, &f.project).await.unwrap().is_empty(), "还没有工作区");
    assert!(unit::view_in(&f.app, &f.project, "001").await.is_err());

    let tree = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, "001");
    git(&f.project.path, &["worktree", "add", "-q", "-b", "req/001", &tree.display().to_string()]);
    assert_eq!(unit::places(&f.app, &f.project).await.unwrap(), [unit::Place { workspace: "001".into(), label: "需求 001 退款".into() }]);
    let rows = |v: &unit::View| v.suites.iter().flat_map(|s| &s.modules).flat_map(|m| &m.groups).flat_map(|g| &g.tests).map(|t| (t.name.clone(), t.result.clone(), t.affected, t.inherited)).collect::<Vec<_>>();
    let view = unit::view_in(&f.app, &f.project, "001").await.unwrap();
    assert!(rows(&view).iter().all(|(n, r, affected, inherited)| !affected && (n == "known" || (*inherited && !r.is_empty()))), "什么都没改，全部沿用：{:?}", rows(&view));
    assert!(unit::run(&mut f.app, &f.project, &here(Only::Changed), &Quiet).await.unwrap_err().to_string().contains("现在没有要跑的"));

    // 需求改了 common（提交了）和一条新测试（没提交）
    write(&tree, "common/src/main/java/demo/Math.java", "class Math { int z; }\n");
    commit(&tree);
    write(&tree, "order/src/test/java/demo/NewTest.java", &class("NewTest", &["refund"]));
    let view = unit::view_in(&f.app, &f.project, "001").await.unwrap();
    let affected: Vec<String> = rows(&view).into_iter().filter(|r| r.2).map(|r| r.0).collect();
    assert_eq!(affected, ["add", "flaky", "refund", "ok", "bad"], "order 用到 common；tools 和网页不算");
    let _ = std::fs::remove_file(f.project.path.join("calls.log"));
    unit::run(&mut f.app, &f.project, &here(Only::Changed), &Quiet).await.unwrap();
    let view = unit::view_in(&f.app, &f.project, "001").await.unwrap();
    assert_eq!(view.last.as_ref().unwrap().summary, "改动影响到的和没跑过的 5 条：通过 4，失败 1，其中重跑后才通过 1");
    assert!(rows(&view).iter().all(|r| !r.2));
    let calls = std::fs::read_to_string(tree.join("calls.log")).unwrap();
    assert!(!calls.contains("tools") && f.calls().is_empty() && !tree.join("web/node_modules").exists(), "只在需求的工作区里跑：{calls}");

    // 主目录看不到需求的结果和运行记录
    let view = unit::view(&f.app, &f.project).await.unwrap();
    assert!(!rows(&view).iter().any(|r| r.0 == "refund") && view.last.unwrap().summary.contains("通过 5，失败 1"));

    // 需求改了网页：先装依赖再跑
    write(&tree, "web/src/a.test.ts", "甲 = passed\n乙 = failed\n");
    unit::run(&mut f.app, &f.project, &here(Only::Changed), &Quiet).await.unwrap();
    let view = unit::view_in(&f.app, &f.project, "001").await.unwrap();
    assert!(rows(&view).contains(&("乙".into(), "失败".into(), false, false)), "{:?}", rows(&view));

    // 分支是在启用清单之前建的
    std::fs::remove_file(tree.join("unit-tests.json")).unwrap();
    assert!(unit::view_in(&f.app, &f.project, "001").await.unwrap().error.contains("还没有测试清单"));
}
