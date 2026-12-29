//! 集成测试按端来测：清单两份比对、开测前查环境、分批、测完一批记一批。角色用脚本代替，检查命令是真的。

use crewforge_engine::provider::claude::{AgentEvent, ApprovalRequest, Decision};
use crewforge_store::app::{AppData, Project};
use crewforge_studio::cases::{self, Scope};
use crewforge_studio::flow::Observer;
use crewforge_studio::integration::{self, Ask};
use crewforge_studio::role::Role;
use crewforge_studio::session::Approver;
use crewforge_studio::{ai_test, bugs};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

struct Deny;
impl Approver for Deny {
    async fn ask(&self, _: Role, _: &ApprovalRequest, _: &str) -> Decision {
        Decision::Deny("不许".into())
    }
}

struct Quiet;
impl Observer for Quiet {
    fn changed(&self) {}
    fn event(&self, _: Role, _: &AgentEvent) {}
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

fn write(dir: &Path, path: &str, text: &str) {
    let path = dir.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn commit(dir: &Path) {
    git(dir, &["add", "-A"]);
    git(dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--no-verify", "-m", "夹具"]);
}

fn case(id: &str, on: &str) -> String {
    let on = if on.is_empty() { String::new() } else { format!("端：{on}　") };
    format!("## {id} 规则 {id}\n类型：集成　验证：自动　{on}需求：001\n\n预期 {id}\n\n")
}

/// 两个网页、一个接口、一个手机应用。整套在运行的标志是数据目录外的 up 文件，演练环境的是 drill。
fn manifest(up: &Path) -> Value {
    let flag = |name: &str| format!("test -f '{}' || {{ echo {name} 没起来; exit 1; }}", up.join(name).display());
    json!({
        "environments": [
            {"name": "本地整套", "ready": [{"name": "服务都在", "command": flag("up")}], "start": ["./up.sh"], "start_note": "约 20 分钟"},
            {"name": "演练环境", "ready": [{"name": "演练集群", "command": flag("drill")}]}
        ],
        "surfaces": [
            {"name": "用户端", "kind": "web", "environment": "本地整套", "url": "http://localhost:8088/", "accounts": ["用户"]},
            {"name": "后台", "kind": "web", "environment": "本地整套", "url": "http://admin.localhost:8088/", "accounts": ["管理员"]},
            {"name": "开放接口", "kind": "api", "environment": "本地整套", "url": "http://localhost:8000/"},
            {"name": "演练后台", "kind": "web", "environment": "演练环境", "url": "http://drill.localhost:8088/"},
            {"name": "手机", "kind": "mobile", "environment": "本地整套"}
        ],
        "accounts": [{"name": "用户", "how": "register"}, {"name": "管理员", "how": "login"}],
        "cases": {"下单": ["用户端"], "对账": ["开放接口"], "后台": ["后台"]},
        "rules": ["改过的配置要恢复"]
    })
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = AppData::open(tmp.path().join("data")).unwrap();
    let company = app.create_company("公司", "").unwrap();
    let project = app.create_project(&company.id, "商店", "算退款", &tmp.path().join("shop")).unwrap();
    let dir = &project.path;
    let orders: String = (1..=22).map(|n| case(&format!("C-下单-{n:03}"), "")).collect();
    write(dir, "docs/用例/下单.md", &format!("# 下单\n\n{orders}"));
    write(dir, "docs/用例/对账.md", &format!("# 对账\n\n{}{}", case("C-对账-001", ""), case("C-对账-002", "手机")));
    write(dir, "docs/用例/后台.md", &format!("# 后台\n\n{}{}", case("C-后台-001", "用户端、后台"), case("C-后台-002", "演练后台")));
    write(dir, "integration-tests.json", &manifest(tmp.path()).to_string());
    commit(dir);
    let f = Fixture { tmp, app, project };
    f.replies(&[]);
    f
}

impl Fixture {
    /// 角色每次执行按顺序回复下一段：`{` 开头的是集成测试的报告，别的是普通回复；用完了按提示里的用例全部报符合。
    fn replies(&self, replies: &[String]) {
        for old in std::fs::read_dir(self.tmp.path()).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().starts_with("reply-")) {
            std::fs::remove_file(old.path()).unwrap();
        }
        for (n, r) in replies.iter().enumerate() {
            std::fs::write(self.tmp.path().join(format!("reply-{}", n + 1)), r).unwrap();
        }
        let _ = std::fs::remove_file(self.tmp.path().join("count"));
        let script = r##"#!/usr/bin/env python3
import json, os, re, sys
t = os.environ.get('T') or 'TMP'
line = sys.stdin.readline()
open(t + '/args', 'a').write(' '.join(sys.argv[1:]) + '\n=====\n')
n = int(open(t + '/count').read()) + 1 if os.path.exists(t + '/count') else 1
open(t + '/count', 'w').write(str(n))
asked = json.loads(line)['message']['content']
asked = asked if isinstance(asked, str) else asked[0]['text']
path = f'{t}/reply-{n}'
full = lambda ids: json.dumps({'cases': [{'id': i, 'checks': [{'expect': f'预期 {i}', 'saw': f'看到 {i}', 'result': '符合'}]} for i in ids], 'unavailable': ''})
text = open(path).read() if os.path.exists(path) else full(re.findall(r'^## (C-\S+)', asked, re.M))
if '产品停了' in text: os.remove(t + '/up')
out = {'type': 'result', 'subtype': 'success', 'is_error': False, 'result': text, 'usage': {}, 'total_cost_usd': 0.5}
if text.startswith('{'): out['structured_output'] = json.loads(text)
print(json.dumps({'type': 'system', 'subtype': 'init', 'session_id': 'x'}))
print(json.dumps(out))
"##;
        let path = self.tmp.path().join("fake");
        std::fs::write(&path, script.replace("TMP", &self.tmp.path().display().to_string())).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let toml: String = Role::ALL.iter().map(|r| format!("[{}]\nprogram = \"{}\"\n", r.key(), path.display())).collect();
        std::fs::write(self.app.root().join("roles.toml"), toml).unwrap();
    }

    fn up(&self, name: &str) {
        std::fs::write(self.tmp.path().join(name), "").unwrap();
    }

    async fn test(&mut self, ask: Ask) -> anyhow::Result<()> {
        ai_test::run(&mut self.app, &self.project, &ask, &Deny, &Quiet).await
    }

    fn asked(&self) -> Vec<String> {
        self.app.events().unwrap().events.into_iter().filter(|e| e.kind == "run_started").map(|e| e.data["instruction"].as_str().unwrap().to_string()).collect()
    }

    fn last(&self) -> cases::LastRun {
        cases::view(&self.app, &self.project).unwrap().ai_last.unwrap()
    }

    fn result(&self, id: &str) -> String {
        cases::view(&self.app, &self.project).unwrap().groups.iter().flat_map(|g| &g.items).find(|c| c.id == id).unwrap().ai.result.clone()
    }
}

/// AI 交的报告：每条用例逐项（预期、看到、结果）。
fn report(cases: &[(&str, &[(&str, &str, &str)])], unavailable: &str) -> String {
    let cases: Vec<Value> = cases.iter().map(|(id, checks)| json!({"id": id, "checks": checks.iter().map(|(e, s, r)| json!({"expect": e, "saw": s, "result": r})).collect::<Vec<_>>()})).collect();
    json!({"cases": cases, "unavailable": unavailable}).to_string()
}

fn all() -> Ask {
    Scope::All.into()
}

/// 产品没起来：不调用模型，只有一条原因，每条用例原来的结果不动。
#[tokio::test]
async fn nothing_is_spent_when_the_product_is_not_running() {
    let mut f = fixture();
    let preview = integration::preview(&f.app, &f.project, &all()).await.unwrap();
    assert!(preview.batches.is_empty() && preview.logins.is_empty());
    let whole = preview.blocked.iter().find(|b| b.reason.contains("本地整套")).unwrap();
    assert_eq!((whole.count, whole.reason.as_str()), (24, "“本地整套”没准备好：服务都在（up 没起来）"));
    assert_eq!((whole.start.clone(), whole.note.as_str()), (vec!["./up.sh".to_string()], "约 20 分钟"));
    assert!(preview.blocked.iter().any(|b| b.count == 1 && b.reason.contains("“手机”还不能编译") && b.reason.contains("dev-mobile.json")), "{:?}", preview.blocked);

    let error = f.test(all()).await.unwrap_err().to_string();
    assert!(error.contains("24 条没测") && error.contains("up 没起来"), "{error}");
    assert!(f.asked().is_empty(), "没有调用模型");
    let last = f.last();
    assert!(!last.ok && last.summary.starts_with("没测成：24 条没测") && last.cost_usd.is_none(), "{last:?}");
    assert_eq!(f.result("C-下单-001"), "");

    // 测过之后再停：原来的结果还在
    f.up("up");
    f.test(Scope::Case("C-下单-001".into()).into()).await.unwrap();
    std::fs::remove_file(f.tmp.path().join("up")).unwrap();
    f.test(all()).await.unwrap_err();
    assert_eq!(f.result("C-下单-001"), "通过");

    // 没有清单时说清楚下一步
    std::fs::remove_file(f.project.path.join("integration-tests.json")).unwrap();
    commit(&f.project.path);
    assert!(f.test(all()).await.unwrap_err().to_string().contains("还没有集成测试清单"));
}

/// 手机端：编译命令要先有、先确认；之后这一批只带手机的工具，版本按手机目录的代码算。
#[tokio::test]
async fn a_mobile_app_is_tested_once_its_build_is_confirmed() {
    let mut f = fixture();
    f.up("up");
    let one = || Ask::from(Scope::Case("C-对账-002".into()));
    let why = async |f: &Fixture| integration::preview(&f.app, &f.project, &one()).await.unwrap().blocked[0].reason.clone();
    let build = "echo 编译";
    write(&f.project.path, "app/main.txt", "第一版");
    let mut known = manifest(f.tmp.path());
    known["environments"][0]["version"] = json!("echo v1");
    write(&f.project.path, "integration-tests.json", &known.to_string());
    write(&f.project.path, "dev-mobile.json", &json!({"dir": "app", "build": build, "app": "out/Demo.app"}).to_string());
    commit(&f.project.path);
    assert!(why(&f).await.contains("还没有经过你确认"));
    assert!(f.test(one()).await.unwrap_err().to_string().contains("还没有经过你确认") && f.asked().is_empty());

    // 提出人不用选需求：看的、确认的都是项目主目录里的
    let host = crewforge_engine::debug::host(f.app.root()).unwrap();
    let me = crewforge_engine::workspace::WorkspaceManager::new(f.app.root()).worktree_path(&f.project.path, crewforge_engine::debug::PERSON);
    host.set_source(&me, &f.project.path).unwrap();
    host.confirm_mobile_shown(&me, build).unwrap();
    let preview = integration::preview(&f.app, &f.project, &one()).await.unwrap();
    assert!(preview.blocked.is_empty() && preview.batches[0].surfaces == ["手机"]);
    f.test(one()).await.unwrap();
    let asked = f.asked().pop().unwrap();
    assert!(asked.contains("app_run") && asked.contains("- 手机：虚拟 iPhone 上的手机应用") && !asked.contains("browser_read"), "{asked}");
    assert!(std::fs::read_to_string(f.tmp.path().join("args")).unwrap().contains("Bearer "));

    // 环境没变、手机的代码没变：前后矛盾先核实；手机的代码变了就是真的不符合
    let bad = || report(&[("C-对账-002", &[("余额", "看到 0", "不符合")])], "");
    f.replies(&[bad()]);
    f.test(one()).await.unwrap();
    let first = f.result("C-对账-002");
    f.replies(&[]);
    f.test(one()).await.unwrap();
    write(&f.project.path, "app/main.txt", "第二版");
    commit(&f.project.path);
    f.replies(&[bad()]);
    f.test(one()).await.unwrap();
    assert_eq!((first.as_str(), f.result("C-对账-002").as_str()), ("判断不了", "失败"));
}

/// 一个业务功能一批，一批最多 20 条、一个会话；每批只带用得到的说明和工具；测不了的写明，不挡别的。
#[tokio::test]
async fn cases_are_tested_in_batches_by_feature_and_surface() {
    let mut f = fixture();
    f.up("up");
    let preview = integration::preview(&f.app, &f.project, &all()).await.unwrap();
    let batches: Vec<(String, Vec<String>, usize)> = preview.batches.iter().map(|b| (b.feature.clone(), b.surfaces.clone(), b.count)).collect();
    let row = |f: &str, s: &[&str], n: usize| (f.to_string(), s.iter().map(|x| x.to_string()).collect::<Vec<_>>(), n);
    assert_eq!(batches, [row("下单", &["用户端"], 20), row("下单", &["用户端"], 2), row("后台", &["用户端", "后台"], 1), row("对账", &["开放接口"], 1)]);
    assert_eq!(preview.logins.iter().map(|l| (l.surface.as_str(), l.url.as_str(), l.account.as_str())).collect::<Vec<_>>(), [("后台", "http://admin.localhost:8088/", "管理员")]);

    f.test(all()).await.unwrap();
    let asked = f.asked();
    assert_eq!(asked.len(), 4);
    assert!(asked[0].contains("照做，测完这一条马上恢复") && !asked[0].contains("判断不了"), "只让它报告看到什么，不让它下结论");
    assert!(asked[0].contains("browser_read") && !asked[0].contains("后端接口：") && asked[0].contains("改过的配置要恢复") && asked[0].contains("你自己在产品里注册"));
    assert!(asked[0].contains("普通标签页里的登录只拿来用") && asked[0].contains("在无痕标签页里注册和操作"), "登录是大家共用的，自己注册的要分开");
    assert!(asked[2].contains("http://admin.localhost:8088/") && asked[2].contains("提出人已经在这个浏览器里登录好"));
    assert!(asked[3].contains("后端接口：") && !asked[3].contains("browser_read"));
    let args = std::fs::read_to_string(f.tmp.path().join("args")).unwrap();
    let chrome: Vec<bool> = args.split("\n=====\n").filter(|a| !a.is_empty()).map(|a| a.contains("Bearer ")).collect();
    assert_eq!(chrome, [true, true, true, false], "只有测网页才带浏览器");
    assert!(!args.contains("--chrome"), "不再用人自己的 Chrome");
    // 清单里的几个网址都能打开，另加 127.0.0.1 的写法；登录状态的目录不会被当成没人要的清掉
    let kept = std::fs::read_to_string(f.app.root().join("debug.json")).unwrap();
    assert!(kept.contains("http://admin.localhost:8088/") && kept.contains("http://127.0.0.1") && kept.contains("/aitest"), "{kept}");
    let last = f.last();
    assert_eq!((last.summary.as_str(), last.ok, last.cost_usd), ("通过 24，失败 0，判断不了 0", true, Some(2.0)), "几批合成一次");
    assert!(last.detail.contains("“手机”还不能编译") && last.detail.contains("演练集群"), "{}", last.detail);
    let view = cases::view(&f.app, &f.project).unwrap();
    assert!(view.ai_batch.is_empty() && view.integration.ready);
    assert_eq!(view.groups.iter().flat_map(|g| &g.items).find(|c| c.id == "C-后台-001").unwrap().surfaces, ["用户端", "后台"]);
}

/// 个别用例单独指定端：只有它要等演练环境，同一个功能的别的照测；先后按清单写的来。
#[tokio::test]
async fn one_case_can_need_more_than_its_feature_and_order_is_followed() {
    let mut f = fixture();
    f.up("up");
    let mut m = manifest(f.tmp.path());
    m["cases"]["C-下单-003"] = json!(["用户端", "演练后台"]);
    m["order"] = json!(["对账", "下单"]);
    write(&f.project.path, "integration-tests.json", &m.to_string());
    commit(&f.project.path);
    let shown = |p: &integration::Preview| p.batches.iter().map(|b| (b.feature.clone(), b.count)).collect::<Vec<_>>();
    let before = integration::preview(&f.app, &f.project, &all()).await.unwrap();
    assert_eq!(shown(&before), [("对账".to_string(), 1), ("下单".into(), 20), ("下单".into(), 1), ("后台".into(), 1)]);
    assert_eq!(before.blocked.iter().find(|b| b.reason.contains("演练环境")).unwrap().count, 2);
    f.up("drill");
    let after = integration::preview(&f.app, &f.project, &all()).await.unwrap();
    // 用的端不同也在同一批里：后面的用例可能要接着前面的账户做
    assert_eq!(after.batches[1].surfaces, ["用户端", "演练后台"]);
    assert_eq!(shown(&after), [("对账".to_string(), 1), ("下单".into(), 20), ("下单".into(), 2), ("后台".into(), 2)]);
    f.test(all()).await.unwrap();
    let asked = f.asked();
    let order: Vec<usize> = ["## C-下单-002 规则 C-下单-002\n在哪测：用户端\n", "## C-下单-003 规则 C-下单-003\n在哪测：用户端、演练后台\n", "## C-下单-004 规则 C-下单-004\n在哪测：用户端\n"].iter().map(|w| asked[1].find(w).unwrap_or_else(|| panic!("{w}\n{}", asked[1]))).collect();
    assert!(order.is_sorted(), "按文件里的先后");
    assert!(!asked[2].contains("在哪测：用户端\n"), "只有一个端不用每条都写");

    m["cases"]["C-下单-999"] = json!(["用户端"]);
    m["order"] = json!(["对账", "对账"]);
    let said = integration::manifest::problems(&serde_json::from_value(m).unwrap(), &f.project.path).join("\n");
    assert!(said.contains("C-下单-999 不是") && said.contains("写了两次"), "{said}");
}

/// 中途产品停了：测完的都在，这一批剩下的和后面的批次不记；再点只测剩下的。
#[tokio::test]
async fn stopping_half_way_keeps_what_was_tested() {
    let mut f = fixture();
    f.up("up");
    f.replies(&[report(&[("C-下单-001", &[("已冻结", "余额没变", "不符合")]), ("C-下单-002", &[("已冻结", "看到已冻结", "符合")]), ("C-下单-003", &[("已冻结", "打不开", "没看到")])], "产品停了，8088 连不上")]);
    let error = f.test(all()).await.unwrap_err().to_string();
    assert!(error.contains("环境不可用：产品停了"), "{error}");
    assert_eq!(f.asked().len(), 1, "后面的批次不再开始");
    assert_eq!([f.result("C-下单-001"), f.result("C-下单-002"), f.result("C-下单-003")], ["失败", "通过", ""]);
    assert_eq!(f.last().summary, "通过 1，失败 1，判断不了 0，还有 22 条没测。中途停下：环境不可用：产品停了，8088 连不上");
    assert_eq!(bugs::view(&f.project).unwrap().len(), 1);

    // 两批之间停的：下一批开始前就发现
    f.up("up");
    let ids: Vec<String> = (4..=20).map(|n| format!("C-下单-{n:03}")).collect();
    let rest: Vec<(&str, &[(&str, &str, &str)])> = ids.iter().map(|id| (id.as_str(), &[("好", "好（测完后产品停了）", "符合")][..])).collect();
    f.replies(&[report(&rest, "")]);
    let error = f.test(all()).await.unwrap_err().to_string();
    assert!(error.contains("环境不可用：“本地整套”服务都在（up 没起来）"), "{error}");
    assert_eq!(f.asked().len(), 2);

    // 只测没测过的和没通过的；先测一批看看
    f.up("up");
    f.replies(&[]);
    let left = Ask { scope: Scope::All, left: true, first: true, env: String::new() };
    f.test(left.clone()).await.unwrap();
    let asked = f.asked().pop().unwrap();
    assert!(asked.contains("## C-下单-001 ") && asked.contains("## C-下单-003 ") && asked.contains("## C-下单-021 ") && !asked.contains("## C-下单-002 "), "{asked}");
    assert_eq!(f.last().summary, "通过 4，失败 0，判断不了 0");
    assert_eq!(bugs::view(&f.project).unwrap()[0].status, "已关闭");
    f.test(Ask { first: false, ..left.clone() }).await.unwrap();
    assert_eq!(f.last().summary, "通过 2，失败 0，判断不了 0");
}

/// 一批里一条都判断不了：不算测过，不往下测；以前留下的这种记录也不再摊到每条用例上。
#[tokio::test]
async fn a_batch_nobody_could_judge_says_nothing_about_the_cases() {
    let mut f = fixture();
    let old: serde_json::Map<String, Value> = (1..=22).map(|n| (format!("C-下单-{n:03}"), json!({"result": "判断不了", "note": "产品没在运行"}))).collect();
    f.app.append_event("ai_case_results", Some(&f.project.id), json!({"scope": {"kind": "all"}, "results": old, "cost_usd": 0.52, "bugs": []})).unwrap();
    assert_eq!(f.result("C-下单-001"), "");
    assert_eq!(f.last().summary, "没测成：一条都判断不了：产品没在运行");

    f.up("up");
    f.replies(&[report(&[("C-下单-001", &[("已冻结", "页面全白", "没看到")]), ("C-下单-002", &[("已冻结", "同上", "没看到")])], "")]);
    assert!(f.test(all()).await.unwrap_err().to_string().contains("一条都判断不了：没看到：已冻结（页面全白）"));
    assert_eq!((f.asked().len(), f.result("C-下单-001").as_str()), (1, ""));
    // 只测一条时，判断不了就是这一条的结论
    // 预期没全部核对的“通过”不算，也还会列在“没通过的”里等着重测
    f.replies(&[report(&[("C-下单-002", &[("已冻结", "看到已冻结", "符合"), ("英文提示", "没有英文界面", "没看到")])], "")]);
    f.test(Scope::Case("C-下单-002".into()).into()).await.unwrap();
    assert_eq!(f.result("C-下单-002"), "判断不了");
    f.replies(&[report(&[("C-下单-001", &[("已冻结", "看不清", "没看到")])], "")]);
    f.test(Scope::Case("C-下单-001".into()).into()).await.unwrap();
    assert_eq!(f.result("C-下单-001"), "判断不了");
}

/// 测不了的那一项由人看过认可，AI 再测时以新的为准；没按格式交的写明，不当成结果。
#[tokio::test]
async fn you_can_accept_what_the_ai_could_not_judge() {
    let mut f = fixture();
    f.up("up");
    let one = |id: &str| -> Ask { Scope::Case(id.into()).into() };
    f.replies(&["都挺好，全部通过".into()]);
    let error = f.test(one("C-下单-001")).await.unwrap_err().to_string();
    assert!(error.contains("没有按格式交报告") && error.contains("都挺好"), "{error}");
    f.replies(&[report(&[("C-下单-001", &[("新用户有邀请码", "DC0XVU", "符合"), ("老用户自动补一个", "本地没有老用户", "没看到")])], "")]);
    f.test(one("C-下单-001")).await.unwrap();
    assert_eq!(f.result("C-下单-001"), "判断不了");
    assert!(bugs::view(&f.project).unwrap().is_empty(), "没测完不提 bug");

    let summary = f.last().summary;
    ai_test::accept(&mut f.app, &f.project, "", "C-下单-001").unwrap();
    let item = |f: &Fixture| cases::view(&f.app, &f.project).unwrap().groups.iter().flat_map(|g| &g.items).find(|c| c.id == "C-下单-001").unwrap().ai.clone();
    let now = item(&f);
    assert!(now.result == "通过" && now.human && now.note.contains("没看到：老用户自动补一个（本地没有老用户）"), "{now:?}");
    assert_eq!(f.last().summary, summary, "认可一条不改上次测试的概况");
    assert!(ai_test::accept(&mut f.app, &f.project, "", "C-下单-001").is_err() && ai_test::accept(&mut f.app, &f.project, "", "C-没有-001").is_err());
    let left = integration::preview(&f.app, &f.project, &Ask { left: true, ..one("C-下单-001") }).await;
    assert!(left.unwrap_err().to_string().contains("都通过了"), "只测剩下的时不再测它");

    f.replies(&[report(&[("C-下单-001", &[("冻结 100", "冻结 90", "不符合")])], "")]);
    f.test(one("C-下单-001")).await.unwrap();
    let now = item(&f);
    assert!(now.result == "失败" && !now.human && now.note == "预期冻结 100，实际冻结 90" && now.checks.len() == 1, "{now:?}");
    let error = ai_test::accept(&mut f.app, &f.project, "", "C-下单-001").unwrap_err().to_string();
    assert!(error.contains("B001"), "有没关闭的 bug 不能直接算通过：{error}");
    bugs::close(&f.project, "B001").await.unwrap();
    ai_test::accept(&mut f.app, &f.project, "", "C-下单-001").unwrap();
    assert_eq!(f.result("C-下单-001"), "通过");
}

/// 项目自己的测试说明原文交给测试员；说明被挪走了，开测前就说清楚，不花钱。
#[tokio::test]
async fn the_projects_own_testing_guide_reaches_the_tester() {
    let mut f = fixture();
    f.up("up");
    let mut m = manifest(f.tmp.path());
    m["guides"] = json!(["docs/操作要领.md"]);
    write(&f.project.path, "docs/操作要领.md", "# 要领\n\n数字从页面文字里读，不看截图。\n");
    write(&f.project.path, "integration-tests.json", &m.to_string());
    commit(&f.project.path);
    f.test(Scope::Case("C-下单-001".into()).into()).await.unwrap();
    let asked = f.asked().pop().unwrap();
    assert!(asked.contains("=== docs/操作要领.md ===\n# 要领\n\n数字从页面文字里读，不看截图。") && asked.contains("以这里别的要求为准"), "{asked}");

    git(&f.project.path, &["mv", "docs/操作要领.md", "docs/搬走了.md"]);
    commit(&f.project.path);
    for error in [f.test(all()).await.unwrap_err(), integration::preview(&f.app, &f.project, &all()).await.unwrap_err()] {
        assert!(format!("{error:#}").contains("docs/操作要领.md 读不出来"), "{error:#}");
    }
    assert_eq!(f.asked().len(), 1);
}

/// 同一版产品上次通过、这次不符合：先等核实，再测还不符合才提 bug；换了版本、不知道版本的照常提。
#[tokio::test]
async fn a_failure_that_contradicts_the_last_pass_is_checked_before_it_becomes_a_bug() {
    let mut f = fixture();
    f.up("up");
    let version = f.tmp.path().join("version");
    let mut m = manifest(f.tmp.path());
    m["environments"][0]["version"] = json!(format!("cat '{}'", version.display()));
    write(&f.project.path, "integration-tests.json", &m.to_string());
    commit(&f.project.path);
    let one = |id: &str| -> Ask { Scope::Case(id.into()).into() };
    let wrong = |ids: &[&str]| report(&ids.iter().map(|id| (*id, &[("可用 100", "可用 200", "不符合")][..])).collect::<Vec<_>>(), "");
    let bugs = |f: &Fixture| bugs::view(&f.project).unwrap().len();

    std::fs::write(&version, "v1\n").unwrap();
    f.test(all()).await.unwrap();
    assert_eq!(f.result("C-下单-001"), "通过");
    // 一批里几条都这样，也不能当成“一条都判断不了、产品没起来”
    f.replies(&[wrong(&["C-下单-001", "C-下单-002"]), report(&[("C-下单-021", &[("好", "好", "符合")])], "")]);
    f.test(all()).await.unwrap();
    assert_eq!([f.result("C-下单-001"), f.result("C-下单-002")], ["判断不了", "判断不了"]);
    let item = cases::view(&f.app, &f.project).unwrap().groups.iter().flat_map(|g| &g.items).find(|c| c.id == "C-下单-001").unwrap().ai.clone();
    assert!(item.note.contains("前后不一致") && item.note.contains("预期可用 100，实际可用 200") && item.checks.len() == 1, "{item:?}");
    assert_eq!(bugs(&f), 0);

    // 001 再测还是不符合：提 bug；002 再测通过：是看错了
    f.replies(&[wrong(&["C-下单-001"]), report(&[("C-下单-002", &[("可用 100", "可用 100", "符合")])], "")]);
    f.test(one("C-下单-001")).await.unwrap();
    f.test(one("C-下单-002")).await.unwrap();
    assert_eq!([f.result("C-下单-001"), f.result("C-下单-002")], ["失败", "通过"]);
    assert_eq!(bugs(&f), 1);

    // 换了一版：上次通过说明不了什么
    std::fs::write(&version, "v2\n").unwrap();
    f.replies(&[wrong(&["C-下单-002"])]);
    f.test(one("C-下单-002")).await.unwrap();
    assert_eq!((f.result("C-下单-002").as_str(), bugs(&f)), ("失败", 2));

    // 版本读不出来：不知道是不是同一版，照常提
    std::fs::remove_file(&version).unwrap();
    f.replies(&[report(&[("C-下单-003", &[("好", "好", "符合")])], ""), wrong(&["C-下单-003"])]);
    f.test(one("C-下单-003")).await.unwrap();
    f.test(one("C-下单-003")).await.unwrap();
    assert_eq!((f.result("C-下单-003").as_str(), bugs(&f)), ("失败", 3));
}

/// 架构师和测试各写一份、系统比对；你确认后才写进项目；检查命令运行不了的不写。
#[tokio::test]
async fn two_roles_draft_the_manifest_and_you_confirm_it() {
    let mut f = fixture();
    std::fs::remove_file(f.project.path.join("integration-tests.json")).unwrap();
    commit(&f.project.path);
    let good = manifest(f.tmp.path());
    let mut other = good.clone();
    other["cases"]["对账"] = json!(["用户端"]);
    let mut bad = good.clone();
    bad["surfaces"][0]["url"] = json!("https://shop.example.com/");
    let reply = |m: &Value| format!("整理好了。\n```json\n{m}\n```");
    f.replies(&[reply(&bad), reply(&good), reply(&other), reply(&good)]);
    integration::draft(&mut f.app, &f.project, "", "", &Deny, &Quiet).await.unwrap();
    let asked = f.asked();
    assert_eq!(asked.len(), 4);
    assert!(asked[1].contains("url 要写本机地址"), "不合格的退回架构师");
    assert!(asked[2].contains("下单、后台、对账") && !asked[2].contains("另有一份"), "测试不知道已经有一份");
    assert!(asked[3].contains("对账 在 后端接口 localhost:8000 测：只有架构师写了"), "{}", asked[3]);
    let view = integration::view(&f.app, &f.project).unwrap();
    assert!(!view.ready && view.draft.is_some() && view.error.is_empty());
    assert_eq!(view.compared.unwrap().left.len(), 2, "仍不一致的给人看");
    assert!(!f.project.path.join("integration-tests.json").exists());

    integration::enable(&mut f.app, &f.project, &Quiet).await.unwrap();
    let view = integration::view(&f.app, &f.project).unwrap();
    assert!(view.ready && view.draft.is_none(), "产品没起来也能启用");
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]), "");

    let mut broken = good.clone();
    broken["environments"][0]["ready"][0]["command"] = json!("no-such-tool-crewforge --health");
    f.replies(&[reply(&broken), reply(&broken)]);
    integration::draft(&mut f.app, &f.project, "", "换个检查", &Deny, &Quiet).await.unwrap();
    let error = integration::enable(&mut f.app, &f.project, &Quiet).await.unwrap_err().to_string();
    assert!(error.contains("运行不了") && error.contains("no-such-tool-crewforge"), "{error}");
    let view = integration::view(&f.app, &f.project).unwrap();
    assert!(view.ready && view.draft.is_some() && view.error.contains("运行不了"), "旧的还在用，新草稿留着");
}

/// 本机以外的环境：有没答的问题不能启用；域名确认过才测；结果和 bug 各环境分开。
#[tokio::test]
async fn another_environment_is_asked_about_confirmed_and_kept_apart() {
    let mut f = fixture();
    for up in ["up", "drill"] {
        f.up(up);
    }
    let remote = json!({
        "remote": true,
        "environments": [{"name": "服务器整套", "ready": [{"name": "首页打得开", "http": "https://shop-test.example.invalid/"}]}],
        "surfaces": [{"name": "用户端", "kind": "web", "environment": "服务器整套", "url": "https://shop-test.example.invalid/", "accounts": ["用户"]}],
        "accounts": [{"name": "用户", "how": "register"}],
        "cases": {"下单": ["用户端"]},
        "skip": {"后台": "服务器上不动后台", "对账": "要查库"}
    });
    let mut unsure = remote.clone();
    unsure["surfaces"][0]["url"] = json!("");
    unsure["missing"] = json!(["服务器的网址是什么？"]);
    let reply = |m: &Value| format!("整理好了。\n```json\n{m}\n```");
    f.replies(&[reply(&unsure), reply(&unsure), reply(&remote), reply(&remote)]);
    integration::draft(&mut f.app, &f.project, "测试服务器", "", &Deny, &Quiet).await.unwrap();
    let view = integration::view(&f.app, &f.project).unwrap();
    assert_eq!((view.draft_env.as_str(), view.draft.unwrap().missing.len()), ("测试服务器", 1), "查不到的拿来问");
    assert!(integration::enable(&mut f.app, &f.project, &Quiet).await.unwrap_err().to_string().contains("没回答的问题"));
    integration::draft(&mut f.app, &f.project, "测试服务器", "网址是 https://shop-test.example.invalid/", &Deny, &Quiet).await.unwrap();
    let asked = f.asked();
    assert!(asked[2].contains("上一版的草稿") && asked[2].contains("服务器的网址是什么") && asked[2].contains("本机环境的清单"), "{}", asked[2]);
    integration::enable(&mut f.app, &f.project, &Quiet).await.unwrap();
    assert!(f.project.path.join("integration-tests.测试服务器.json").exists());
    let view = integration::view(&f.app, &f.project).unwrap();
    assert!(view.ready && view.targets.len() == 1 && view.targets[0].unconfirmed.is_empty(), "启用时一起确认域名");

    // 清单里换了域名：确认之前什么都不查、不测
    let path = f.project.path.join("integration-tests.测试服务器.json");
    std::fs::write(&path, std::fs::read_to_string(&path).unwrap().replace("shop-test.", "shop-other.")).unwrap();
    commit(&f.project.path);
    let there = Ask { env: "测试服务器".into(), ..all() };
    let preview = integration::preview(&f.app, &f.project, &there).await.unwrap();
    assert_eq!((preview.unconfirmed.clone(), preview.blocked.len()), (vec!["shop-other.example.invalid".to_string()], 0));
    assert!(f.test(there.clone()).await.unwrap_err().to_string().contains("还没确认过"));
    integration::confirm(&mut f.app, &f.project, "测试服务器").unwrap();
    let preview = integration::preview(&f.app, &f.project, &there).await.unwrap();
    let skipped: Vec<_> = preview.blocked.iter().filter(|b| b.reason.starts_with("这个环境不测")).collect();
    assert!(preview.unconfirmed.is_empty() && skipped.len() == 1 && skipped[0].count > 1 && skipped[0].reason.contains("后台 ") && skipped[0].reason.contains("对账 "), "不测的合成一条：{:?}", preview.blocked);

    // 本机通过的、提过的 bug，和这个环境互不影响
    ai_test::accept(&mut f.app, &f.project, "", "C-下单-001").unwrap();
    let on = |f: &Fixture, env: &str| cases::view_on(&f.app, &f.project, env).unwrap().groups.iter().flat_map(|g| &g.items).find(|c| c.id == "C-下单-001").unwrap().ai.result.clone();
    assert_eq!((on(&f, "").as_str(), on(&f, "测试服务器").as_str()), ("通过", ""));
    ai_test::accept(&mut f.app, &f.project, "测试服务器", "C-下单-001").unwrap();

    integration::remove(&f.project, "测试服务器").await.unwrap();
    assert!(!path.exists() && integration::view(&f.app, &f.project).unwrap().targets.is_empty());
    assert_eq!(git(&f.project.path, &["status", "--porcelain"]), "");
}

/// 网址检查用真的 HTTP：连不上和 5xx 不算，要登录的 401 算。
#[tokio::test]
async fn an_address_is_ready_when_something_answers() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut buf = [0; 1024];
            let n = stream.read(&mut buf).unwrap();
            let code = if String::from_utf8_lossy(&buf[..n]).contains("/bad") { "503 No" } else { "401 No" };
            let _ = write!(stream, "HTTP/1.1 {code}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    let env = |path: &str, port: u16| serde_json::from_value(json!({"name": "本地", "ready": [{"name": "首页", "http": format!("http://127.0.0.1:{port}{path}")}]})).unwrap();
    let here = Path::new("/");
    assert!(integration::not_ready(here, &env("/", port)).await.unwrap().is_empty());
    assert!(integration::not_ready(here, &env("/bad", port)).await.unwrap()[0].contains("返回 503"));
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    assert!(integration::not_ready(here, &env("/", closed)).await.unwrap()[0].contains("连不上"));
}

impl Fixture {
    /// 测试角色换成别的引擎；假 CLI 按 Codex 的事件格式交报告，提示里的用例全部报符合。
    fn tester(&self, engine: &str) {
        let script = r##"#!/usr/bin/env python3
import json, os, re, sys
args = sys.argv[1:]
open('TMP/args', 'a').write(' '.join(args) + '\n=====\n')
say = lambda v: print(json.dumps(v))
asked = sys.stdin.read()
schema = json.load(open(args[args.index('--output-schema') + 1]))
def strict(s):
    assert s.get('type'), s
    if s['type'] == 'object':
        assert s['additionalProperties'] is False and sorted(s['required']) == sorted(s['properties']), s
        for p in s['properties'].values(): strict(p)
    if s['type'] == 'array': strict(s['items'])
strict(schema)
report = {'cases': [{'id': i, 'checks': [{'expect': '预期', 'saw': '看到', 'result': '符合'}]} for i in re.findall(r'^## (C-\S+)', asked, re.M)], 'unavailable': ''}
text = json.dumps(report, ensure_ascii=False)
say({'type': 'thread.started', 'thread_id': 't-1'})
say({'type': 'item.completed', 'item': {'id': 'item_0', 'type': 'agent_message', 'text': text}})
say({'type': 'turn.completed', 'usage': {'input_tokens': 10, 'output_tokens': 2}})
"##;
        let path = self.tmp.path().join(format!("fake-{engine}"));
        std::fs::write(&path, script.replace("TMP", &self.tmp.path().display().to_string())).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(self.app.root().join("roles.toml"), format!("[tester]\nengine = \"{engine}\"\nprogram = \"{}\"\n", path.display())).unwrap();
    }

    /// 执行记录里的一种内容。
    fn said(&self, kind: &str) -> Vec<Value> {
        let dir = self.app.root().join("transcripts").join(&self.project.id);
        let text = std::fs::read_to_string(dir.join("aitest.jsonl")).unwrap();
        text.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).filter(|e| e["kind"] == kind).map(|e| e["data"].clone()).collect()
    }
}

/// Codex 当测试：网页和接口都测；沙箱开着，只多给临时目录；报告记成逐项核对，不是一段 JSON 文字。
#[tokio::test]
async fn codex_can_be_the_tester() {
    let mut f = fixture();
    f.up("up");
    f.tester("codex");
    f.test(all()).await.unwrap();
    assert_eq!((f.last().summary.as_str(), f.last().cost_usd), ("通过 24，失败 0，判断不了 0", None));
    let args = std::fs::read_to_string(f.tmp.path().join("args")).unwrap();
    let runs: Vec<&str> = args.split("\n=====\n").filter(|a| !a.is_empty()).collect();
    assert_eq!(runs.iter().map(|a| a.contains("mcp_servers.crewforge.url")).collect::<Vec<_>>(), [true, true, true, false], "只有测网页才带浏览器");
    let scratch = crewforge_studio::session::ai_test_scratch(f.app.root(), &f.project.id);
    assert!(runs.iter().all(|a| a.contains(r#"sandbox_mode="workspace-write""#) && a.contains(&scratch.display().to_string())), "{args}");
    let tools = f.said("tool");
    assert!(tools.len() == 4 && tools.iter().all(|t| t["name"] == "StructuredOutput" && t["input"]["cases"].is_array()), "{tools:?}");
    assert!(f.said("text").is_empty());
}

/// 别的引擎不会测：开测前就说明换谁，不花钱。
#[tokio::test]
async fn other_engines_are_refused_before_anything_is_spent() {
    let mut f = fixture();
    f.up("up");
    for engine in ["antigravity", "copilot"] {
        f.tester(engine);
        let error = integration::preview(&f.app, &f.project, &all()).await.unwrap_err().to_string();
        assert!(error.contains(engine) && error.contains("Claude 和 Codex"), "{error}");
        f.test(all()).await.unwrap_err();
    }
    assert!(f.asked().is_empty(), "没有调用模型");
}
