//! 用真的 Claude（或 Codex，见 `pick_engine`）、真的沙箱和真的 Chrome：两个工作区同时修同一个 Vite 项目，各看各的页面。要花额度，手工跑：
//! `CREWFORGE_TEST_CHROME=<Chrome for Testing 目录> cargo test -p crewforge-studio --test debug_real -- --ignored --nocapture`

use crewforge_engine::debug;
use crewforge_engine::provider::claude::{ApprovalRequest, Decision};
use crewforge_engine::workspace::WorkspaceManager;
use crewforge_store::app::{AppData, Project};
use crewforge_studio::role::Role;
use crewforge_studio::session::{self, Approver, Mode, Request};
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;

#[derive(Default)]
struct Deny(Mutex<Vec<String>>);
impl Approver for Deny {
    async fn ask(&self, _role: Role, request: &ApprovalRequest, reason: &str) -> Decision {
        self.0.lock().unwrap().push(format!("{} {}：{reason}", request.tool_name, request.input));
        Decision::Deny("测试里一律拒绝".into())
    }
}

/// `CREWFORGE_TEST_ENGINE=codex` 换引擎，默认 Claude；`CREWFORGE_TEST_MODEL` 换模型。
fn pick_engine(root: &Path) {
    let engine = std::env::var("CREWFORGE_TEST_ENGINE").unwrap_or_else(|_| "claude".into());
    let model = std::env::var("CREWFORGE_TEST_MODEL").unwrap_or_else(|_| if engine == "claude" { "claude-sonnet-5-5".into() } else { String::new() });
    std::fs::write(root.join("roles.toml"), ["developer", "tester"].map(|role| format!("[{role}]\nengine = \"{engine}\"\nmodel = \"{model}\"\n")).concat()).unwrap();
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git").current_dir(dir).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

async fn fix(root: &Path, project: &Project, chat: &str, instruction: &str, used: &[&str]) {
    let mut app = AppData::open(root).unwrap();
    let deny = Deny::default();
    let request = Request { project, target: chat, role: Role::Developer, instruction, mode: Mode::Vibe, purpose: "vibe" };
    let began = std::time::Instant::now();
    let out = session::run(&mut app, &request, &deny, &|_| {}).await.unwrap();
    let log = std::fs::read_to_string(find(&root.join("transcripts"), chat)).unwrap();
    let steps: Vec<String> = log
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|e| e["kind"] == "tool" || e["kind"] == "result" && e["data"]["is_error"] == true)
        .map(|e| format!("  {} {}", e["data"]["name"].as_str().unwrap_or("✗"), if e["kind"] == "tool" { e["data"]["input"].to_string() } else { e["data"]["content"].to_string() }.chars().take(160).collect::<String>()))
        .collect();
    println!("== {chat} {:?} ${:?}\n{}\n改了 {:?}，越界 {:?}\n问了人 {:?}\n{}\n", began.elapsed(), out.result.cost_usd, steps.join("\n"), out.changed, out.forbidden, deny.0.lock().unwrap(), out.result.text);
    assert!(!out.result.is_error && out.commit.is_some() && out.forbidden.is_empty());
    assert!(deny.0.lock().unwrap().iter().all(|asked| !asked.contains(debug::TOOL_PREFIX)), "调试工具不用问人");
    for tool in used {
        assert!(log.contains(&format!("{}{tool}", debug::TOOL_PREFIX)), "没有用 {tool}");
    }
}

fn find(dir: &Path, chat: &str) -> std::path::PathBuf {
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            if e.path().is_dir() {
                dirs.push(e.path());
            } else if e.file_name().to_string_lossy().starts_with(&format!("{chat}.")) {
                return e.path();
            }
        }
    }
    panic!("没有 {chat} 的执行记录");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "要用真的 Claude 和 Chrome for Testing，花额度"]
async fn two_real_developers_debug_their_own_pages_at_the_same_time() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("data");
    let mut app = AppData::open(&root).unwrap();
    std::fs::create_dir_all(root.join("tools")).unwrap();
    std::os::unix::fs::symlink(std::env::var("CREWFORGE_TEST_CHROME").expect("设置 CREWFORGE_TEST_CHROME"), root.join("tools/chrome-for-testing")).unwrap();
    pick_engine(&root);
    let company = app.create_company("示例公司", "").unwrap();
    let project = app.create_project(&company.id, "计数", "网页计数器", &tmp.path().join("counter")).unwrap();
    let command = "npm run dev -- --host 127.0.0.1 --port {port} --strictPort";
    for (path, text) in [
        ("package.json", r#"{"name":"counter","private":true,"type":"module","scripts":{"dev":"vite"},"devDependencies":{"vite":"^7.0.0"}}"#.to_string()),
        ("index.html", "<!doctype html><html lang=zh><head><meta charset=utf-8><title>计数</title></head><body><h1>计数器</h1><p>现在是 <output id=n>1</output></p><button id=add>加一</button><script type=module src=/src/main.js></script></body></html>\n".into()),
        ("src/main.js", "const n = document.querySelector('#n');\ndocument.querySelector('#add').addEventListener('click', () => {\n  n.textContent = n.textContent + 1;\n});\n".into()),
        ("dev-service.json", serde_json::json!({"command": command, "url": "http://127.0.0.1:{port}/"}).to_string()),
        (".gitignore", "node_modules/\ndist/\n".into()),
    ] {
        let path = project.path.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    git(&project.path, &["add", "-A"]);
    git(&project.path, &["commit", "-q", "-m", "计数器"]);
    let at = |name: &str| WorkspaceManager::new(&root).worktree_path(&project.path, name);
    let host = debug::host(&root).unwrap();
    host.confirm(&at("v1"), &debug::Manifest::load(&project.path).unwrap().unwrap()).unwrap();

    let ask = |title: &str| format!("页面上点“加一”，数字变得不对。修好它，并把一级标题改成“{title}”。改完在浏览器里点两次“加一”，确认数字是 3。");
    let used = ["service_start", "browser_open", "browser_click"];
    let (one, two) = (ask("甲的计数器"), ask("乙的计数器"));
    tokio::join!(fix(&root, &project, "v1", &one, &used), fix(&root, &project, "v2", &two, &used));

    // 接着原来的会话说：工具还在，凭证是新的
    let deny = Deny::default();
    let instruction = "在浏览器里再点一次“加一”，回复现在页面上的数字。不改任何文件。";
    let request = Request { project: &project, target: "v1", role: Role::Developer, instruction, mode: Mode::Vibe, purpose: "vibe" };
    let again = session::run(&mut app, &request, &deny, &|_| {}).await.unwrap();
    println!("== 接着说：续接 {}，{}", again.resumed, again.result.text);
    assert!(again.resumed && again.result.text.contains('4') && again.changed.is_empty());

    // 执行结束后服务和浏览器还在，各是各的页面，数字也对
    for (name, title, other) in [("v1", "甲的计数器", "乙的"), ("v2", "乙的计数器", "甲的")] {
        let debug::ServiceState::Running { url } = host.service_state(&at(name)).await.unwrap() else { panic!("{name} 的服务没在运行") };
        let page = host.with_chrome(&at(name), async |c| { c.open(&url).await?; c.read().await }).await.unwrap();
        assert!(page.contains(title) && !page.contains(other), "{page}");
        let number: usize = page.lines().find(|l| l.contains("按钮“加一”")).unwrap()[1..].split(']').next().unwrap().parse().unwrap();
        let after = host.with_chrome(&at(name), async |c| { c.click(number).await?; c.click(number).await?; c.read().await }).await.unwrap();
        assert!(after.lines().any(|l| l.ends_with("] 3")), "{after}");
        debug::release(&root, &at(name)).await.unwrap();
    }
}

const COUNTER: &str = r#"import 'package:flutter/material.dart';

void main() => runApp(const MaterialApp(home: Counter()));

class Counter extends StatefulWidget {
  const Counter({super.key});
  @override
  State<Counter> createState() => _CounterState();
}

class _CounterState extends State<Counter> {
  String n = '1';
  @override
  Widget build(BuildContext context) => Scaffold(
        appBar: AppBar(title: const Text('计数器')),
        body: Center(
          child: Column(mainAxisSize: MainAxisSize.min, children: [
            Text('现在是 $n'),
            ElevatedButton(onPressed: () => setState(() => n = n + '1'), child: const Text('加一')),
          ]),
        ),
      );
}
"#;

/// 测完把这个数据目录建的虚拟设备都删掉，失败了也删。
struct RemovePhones(String);

impl RemovePhones {
    fn of(root: &Path) -> Self {
        let mark = root.to_string_lossy().bytes().fold(0x811c9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x01000193));
        Self(format!("crewforge-{mark:08x}-"))
    }
}

impl Drop for RemovePhones {
    fn drop(&mut self) {
        let simctl = |args: &[&str]| Command::new("xcrun").arg("simctl").args(args).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        for line in simctl(&["list", "devices"]).lines().filter(|l| l.trim_start().starts_with(&self.0)) {
            if let Some(udid) = line.split(['(', ')']).find(|w| w.len() == 36 && w.matches('-').count() == 4) {
                simctl(&["shutdown", udid]);
                simctl(&["delete", udid]);
            }
        }
    }
}

/// 两个真的 Claude 同时在各自的虚拟 iPhone 上改同一个 Flutter 应用：
/// `CREWFORGE_TEST_FLUTTER=<flutter 程序> cargo test -p crewforge-studio --test debug_real phones -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "要用真的 Claude、Xcode 和 Flutter，花额度，约 4 分钟"]
async fn two_real_developers_debug_their_own_phones_at_the_same_time() {
    let flutter = std::env::var("CREWFORGE_TEST_FLUTTER").expect("设置 CREWFORGE_TEST_FLUTTER");
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("data");
    let mut app = AppData::open(&root).unwrap();
    let _clean = RemovePhones::of(&root);
    pick_engine(&root);
    let company = app.create_company("示例公司", "").unwrap();
    let project = app.create_project(&company.id, "计数", "手机计数器", &tmp.path().join("counter")).unwrap();
    let made = Command::new(&flutter).current_dir(&project.path).args(["create", "--platforms=ios", "--org", "com.example", "-e", "--offline", "counter_app"]).output().unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    std::fs::write(project.path.join("counter_app/lib/main.dart"), COUNTER).unwrap();
    let build = format!("{flutter} build ios --simulator --debug");
    std::fs::write(project.path.join(debug::MOBILE_FILE), serde_json::json!({"dir": "counter_app", "build": build, "app": "build/ios/iphonesimulator/Runner.app"}).to_string()).unwrap();
    git(&project.path, &["add", "-A"]);
    git(&project.path, &["commit", "-q", "-m", "计数器"]);
    let at = |name: &str| WorkspaceManager::new(&root).worktree_path(&project.path, name);
    let host = debug::host(&root).unwrap();
    host.confirm_mobile(&at("v1"), &debug::Mobile::load(&project.path).unwrap().unwrap()).unwrap();

    let ask = |title: &str| format!("手机应用里点“加一”，数字变得不对。修好它，并把顶部标题改成“{title}”。改完在虚拟 iPhone 上点两次“加一”，确认显示“现在是 3”。");
    let used = ["app_run", "app_read", "app_tap"];
    let (one, two) = (ask("甲的计数器"), ask("乙的计数器"));
    tokio::join!(fix(&root, &project, "v1", &one, &used), fix(&root, &project, "v2", &two, &used));
    for (name, title, other) in [("v1", "甲的计数器", "乙的"), ("v2", "乙的计数器", "甲的")] {
        assert_eq!(host.phone_state(&at(name)).unwrap(), debug::PhoneState::Running);
        let page = host.read_phone(&at(name)).await.unwrap();
        assert!(page.contains(title) && page.contains("现在是 3") && !page.contains(other), "{page}");
    }
}

/// 拿真实项目的副本跑几条集成测试用例，看结论和以前是不是一样。产品要已经在本机运行；会在本地产品里注册测试账户：
/// `CREWFORGE_TEST_PROJECT=<副本> CREWFORGE_TEST_CASES=C-a-001,C-b-002 CREWFORGE_TEST_CHROME=… cargo test -p crewforge-studio --test debug_real integration -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "要指定真实项目的副本，花额度"]
async fn real_integration_cases_on_a_copy_of_a_project() {
    use crewforge_store::app::Basics;
    use crewforge_studio::{ai_test, cases, integration};
    struct Quiet;
    impl crewforge_studio::flow::Observer for Quiet {
        fn event(&self, _role: Role, _event: &crewforge_engine::provider::claude::AgentEvent) {}
        fn changed(&self) {}
    }
    let copy = std::env::var("CREWFORGE_TEST_PROJECT").expect("设置 CREWFORGE_TEST_PROJECT");
    let wanted = std::env::var("CREWFORGE_TEST_CASES").expect("设置 CREWFORGE_TEST_CASES");
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("data");
    let mut app = AppData::open(&root).unwrap();
    std::fs::create_dir_all(root.join("tools")).unwrap();
    std::os::unix::fs::symlink(std::env::var("CREWFORGE_TEST_CHROME").expect("设置 CREWFORGE_TEST_CHROME"), root.join("tools/chrome-for-testing")).unwrap();
    pick_engine(&root);
    let company = app.create_company("示例公司", "").unwrap();
    let project = app.register_project(None, &company.id, Basics { name: "副本", description: "", scope: "" }, Path::new(&copy), false, "").unwrap();
    for id in wanted.split(',') {
        let ask = integration::Ask { scope: cases::Scope::Case(id.into()), left: false, first: false, env: String::new() };
        let began = std::time::Instant::now();
        let done = ai_test::run(&mut app, &project, &ask, &Deny::default(), &Quiet).await;
        let events = app.events().unwrap().events;
        let last = events.iter().rev().find(|e| e.kind == "ai_case_results").map(|e| e.data.clone()).unwrap_or_default();
        println!("== {id} {:?} {done:?} ${}\n{}\n", began.elapsed(), last["cost_usd"], serde_json::to_string_pretty(&last["results"]).unwrap());
    }
    let log = std::fs::read_to_string(find(&root.join("transcripts"), "aitest")).unwrap();
    let mut used = std::collections::BTreeMap::new();
    for e in log.lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok()) {
        match e["kind"].as_str() {
            Some("tool") => *used.entry(e["data"]["name"].as_str().unwrap_or_default().to_string()).or_insert(0) += 1,
            Some("result") if e["data"]["is_error"] == true => println!("✗ {}", e["data"]["content"].as_str().unwrap_or_default().chars().take(200).collect::<String>()),
            _ => {}
        }
    }
    println!("{used:#?}");
    std::fs::copy(find(&root.join("transcripts"), "aitest"), std::env::temp_dir().join(format!("crewforge-aitest-{}.jsonl", std::process::id()))).unwrap();
}
