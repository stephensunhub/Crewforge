//! 用真的 Claude、真的沙箱和真的 Chrome：两个工作区同时修同一个 Vite 项目，各看各的页面。要花额度，手工跑：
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

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git").current_dir(dir).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

async fn fix(root: &Path, project: &Project, chat: &str, title: &str) {
    let mut app = AppData::open(root).unwrap();
    let deny = Deny::default();
    let instruction = format!("页面上点“加一”，数字变得不对。修好它，并把一级标题改成“{title}”。改完在浏览器里点两次“加一”，确认数字是 3。");
    let request = Request { project, target: chat, role: Role::Developer, instruction: &instruction, mode: Mode::Vibe, purpose: "vibe" };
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
    for tool in ["service_start", "browser_open", "browser_click"] {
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
    let model = std::env::var("CREWFORGE_TEST_MODEL").unwrap_or_else(|_| "claude-sonnet-5-5".into());
    std::fs::write(root.join("roles.toml"), format!("[developer]\nmodel = \"{model}\"\n")).unwrap();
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

    tokio::join!(fix(&root, &project, "v1", "甲的计数器"), fix(&root, &project, "v2", "乙的计数器"));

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
