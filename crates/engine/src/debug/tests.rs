//! 产品服务用 python 起真的网页服务；浏览器用按同样协议回话的假程序，真的 Chrome 由最后一个测试手工跑。

use super::*;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

/// 和 `python3 -m http.server` 一样，只是开始监听前不反查本机域名：GitHub 的 Mac 上那一步要三十多秒，会等不到服务起来。
const SERVE: &str = "exec python3 -u -c \"import http.server as h, socketserver as s; s.TCPServer.allow_reuse_address = True; s.ThreadingTCPServer(('127.0.0.1', {port}), h.SimpleHTTPRequestHandler).serve_forever()\"";

struct Fixture {
    tmp: tempfile::TempDir,
    host: Arc<Host>,
}

/// 测试失败时也不留下进程：丢掉服务和浏览器就会结束它们。
impl Drop for Fixture {
    fn drop(&mut self) {
        self.host.spaces.lock().unwrap().clear();
        self.host.browsers.lock().unwrap().clear();
    }
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        // 每个测试一段端口：各有各的记录，一起跑时会抢同一个号
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let first = 20000 + (std::process::id() % 100) as u16 * 200 + NEXT.fetch_add(1, Ordering::SeqCst) as u16 * 8;
        let host = host_on(tmp.path(), first..=first + 7, tmp.path().join("xcrun")).unwrap();
        Self { tmp, host }
    }

    /// 建一个工作区，写好启动命令并确认。
    fn space(&self, name: &str, command: &str, seconds: u64) -> PathBuf {
        let dir = self.bare(name, command, seconds);
        self.host.confirm_shown(&dir, command).unwrap();
        dir
    }

    fn bare(&self, name: &str, command: &str, seconds: u64) -> PathBuf {
        let dir = self.tmp.path().join("worktrees/demo-1").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE), json!({"command": command, "url": "http://127.0.0.1:{port}/", "ready_seconds": seconds}).to_string()).unwrap();
        std::fs::write(dir.join("index.html"), format!("<title>{name}</title>")).unwrap();
        dir
    }

    fn install(&self, script: &str) {
        let program = self.tmp.path().join(CHROME);
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn profile(&self) -> PathBuf {
        self.tmp.path().join(PROFILES).join("demo-1").join(SHARED)
    }

    /// 提出人自己的标签页。
    fn me(&self) -> PathBuf {
        self.tmp.path().join("worktrees/demo-1").join(PERSON)
    }

    fn real_chrome(&self) {
        let from = std::env::var("CREWFORGE_TEST_CHROME").expect("设置 CREWFORGE_TEST_CHROME");
        std::fs::create_dir_all(self.tmp.path().join("tools")).unwrap();
        std::os::unix::fs::symlink(&from, self.tmp.path().join("tools/chrome-for-testing")).unwrap();
    }
}

/// 从 3 读、往 4 写的假浏览器。
const FAKE_CHROME: &str = r#"#!/usr/bin/env python3
import json, os
buf = b""; tabs = {}
def say(m): os.write(4, json.dumps(m).encode() + b"\0")
owns = {}
def gone(t):
    say({"method": "Target.detachedFromTarget", "params": {"sessionId": "s" + t[1:]}})
def tab(context="main"):
    n = str(len(tabs) + 1); tabs["t" + n] = "about:blank"; owns["t" + n] = context
    say({"method": "Target.attachedToTarget", "params": {"sessionId": "s" + n, "targetInfo": {"type": "page", "targetId": "t" + n, "browserContextId": context}}})
    return "t" + n
while True:
    got = os.read(3, 65536)
    if not got: break
    buf += got
    while b"\0" in buf:
        one, buf = buf.split(b"\0", 1)
        m = json.loads(one)
        result = {}
        p = m.get("params", {})
        if m["method"] == "Target.setAutoAttach": tab()
        if m["method"] == "Target.createTarget": result = {"targetId": tab(p.get("browserContextId", "main"))}
        if m["method"] == "Target.createBrowserContext": result = {"browserContextId": "c" + str(m["id"])}
        if m["method"] == "Target.disposeBrowserContext": [gone(t) for t, c in owns.items() if c == p["browserContextId"]]
        if m["method"] == "Target.closeTarget": gone(p["targetId"])
        if m["method"] == "Target.getTargetInfo": result = {"targetInfo": {"url": tabs[p["targetId"]], "title": ""}}
        if m["method"] == "Page.navigate":
            tabs["t" + m["sessionId"][1:]] = p["url"]
            result = {"frameId": "t1", "loaderId": "l1"}
            say({"method": "Page.loadEventFired", "sessionId": m["sessionId"], "params": {}})
        if m["method"] == "Test.args":
            import sys
            result = {"args": sys.argv, "pid": os.getpid()}
        if m["method"] == "Test.die": os._exit(1)
        say({"id": m["id"], "result": result})
        if m["method"] == "Browser.close": os._exit(0)
"#;

fn alive(pid: i64) -> bool {
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

async fn title(url: &str) -> String {
    let at = url.trim_start_matches("http://").trim_end_matches('/').to_string();
    tokio::task::spawn_blocking(move || {
        use std::io::{Read, Write};
        let mut s = std::net::TcpStream::connect(&at).unwrap();
        s.write_all(b"GET / HTTP/1.0\r\n\r\n").unwrap();
        let mut text = String::new();
        s.read_to_string(&mut text).unwrap();
        text
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn each_workspace_gets_its_own_service_and_port() {
    let f = Fixture::new();
    let (a, b) = (f.space("001", SERVE, 30), f.space("v1", SERVE, 30));
    assert_eq!(f.host.service_state(&a).await.unwrap(), ServiceState::Stopped);
    let (ra, rb) = tokio::join!(f.host.start_service(&a), f.host.start_service(&b));
    let (ra, rb) = (ra.unwrap(), rb.unwrap());
    assert_ne!(ra.url, rb.url);
    assert!(title(&ra.url).await.contains("<title>001<") && title(&rb.url).await.contains("<title>v1<"), "各看各的");
    assert_eq!(f.host.start_service(&a).await.unwrap(), ra, "已经在运行就不再启动");
    assert!(f.host.service_log(&a, 100).unwrap().contains("GET / HTTP"));

    assert_eq!(f.host.restart_service(&a).await.unwrap(), ra, "重启还是原来的端口");
    f.host.stop_service(&a).await.unwrap();
    assert_eq!(f.host.service_state(&a).await.unwrap(), ServiceState::Stopped);
    assert_eq!(f.host.service_state(&b).await.unwrap(), ServiceState::Running { url: rb.url.clone() }, "不影响别的工作区");

    // 原来的端口被别的程序占了：不关人家，换一个
    let port: u16 = ra.url.trim_end_matches('/').rsplit(':').next().unwrap().parse().unwrap();
    let other = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    let moved = f.host.start_service(&a).await.unwrap();
    assert!(moved.moved && moved.url != ra.url);
    drop(other);
    f.host.sweep_idle(Duration::ZERO).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_confirmed_command_runs() {
    let f = Fixture::new();
    let dir = f.bare("001", "touch ran", 5);
    assert_eq!(f.host.service_state(&dir).await.unwrap(), ServiceState::Unconfirmed { command: "touch ran".into() });
    assert!(f.host.start_service(&dir).await.unwrap_err().to_string().contains("没有经过提出人确认"));
    assert!(f.host.confirm_shown(&dir, SERVE).is_err(), "点确认时命令已经变了，不算");
    f.space("002", SERVE, 5);
    assert!(f.host.start_service(&dir).await.is_err(), "确认的是另一条");
    assert!(!dir.join("ran").exists());
    std::fs::remove_file(dir.join(FILE)).unwrap();
    // 建得早的工作区里还没有这份文件：用确认过的那份
    assert_eq!(f.host.service_state(&dir).await.unwrap(), ServiceState::Stopped);
    f.host.records.forget_project("demo-1").unwrap();
    assert_eq!(f.host.service_state(&dir).await.unwrap(), ServiceState::NotSet);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_that_does_not_come_up_reports_why_and_leaves_nothing_behind() {
    let f = Fixture::new();
    let broken = f.space("001", "echo 缺少依赖 vite >&2; exit 3", 30);
    let e = f.host.start_service(&broken).await.unwrap_err().to_string();
    assert!(e.contains("退出码 3") && e.contains("缺少依赖 vite"), "{e}");

    let silent = f.space("002", "sleep 300 & echo $! > pid; wait", 1);
    let e = f.host.start_service(&silent).await.unwrap_err().to_string();
    assert!(e.contains("等了 1 秒") && e.contains("连不上"), "{e}");
    let pid = std::fs::read_to_string(silent.join("pid")).unwrap().trim().parse().unwrap();
    assert!(!alive(pid), "它起的后台进程也要结束");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_moved_to_the_background_is_refused() {
    let f = Fixture::new();
    // 换了会话的进程不在我们那一组里，以后停不掉
    let away = "python3 -c \"import os,subprocess;p=subprocess.Popen(['python3','serve.py'],start_new_session=True);open('pid','w').write(str(p.pid))\"; sleep 60";
    let dir = f.space("001", away, 20);
    std::fs::write(dir.join("serve.py"), "import http.server as h, os, socketserver as s\ns.TCPServer.allow_reuse_address = True\ns.ThreadingTCPServer(('127.0.0.1', int(os.environ['PORT'])), h.SimpleHTTPRequestHandler).serve_forever()\n").unwrap();
    let e = f.host.start_service(&dir).await.unwrap_err().to_string();
    let pid: i32 = std::fs::read_to_string(dir.join("pid")).unwrap().parse().unwrap();
    unsafe { libc::kill(pid, libc::SIGKILL) };
    assert!(e.contains("不是这次启动的那一组"), "{e}");
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_while_it_is_still_starting_does_not_wait() {
    let f = Fixture::new();
    let dir = f.space("001", "echo $$ > pid; sleep 300", 300);
    let (host, at) = (f.host.clone(), dir.clone());
    let starting = tokio::spawn(async move { host.start_service(&at).await });
    while !std::fs::read_to_string(dir.join("pid")).is_ok_and(|t| t.ends_with('\n')) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(f.host.service_state(&dir).await.unwrap(), ServiceState::Starting);
    tokio::time::timeout(Duration::from_secs(20), f.host.stop_service(&dir)).await.expect("不能等到启动超时").unwrap();
    assert!(starting.await.unwrap().unwrap_err().to_string().contains("被停止"));
    assert_eq!(f.host.service_state(&dir).await.unwrap(), ServiceState::Stopped);
    let pid = std::fs::read_to_string(dir.join("pid")).unwrap().trim().parse().unwrap();
    for _ in 0..200 {
        if !alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("启动到一半的进程没有结束");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_that_dies_later_is_noticed() {
    let f = Fixture::new();
    f.install(FAKE_CHROME);
    let dir = f.space("001", &format!("{} & echo $! > pid; wait; exit 7", SERVE.trim_start_matches("exec ")), 30);
    f.host.start_service(&dir).await.unwrap();
    let pid: i32 = std::fs::read_to_string(dir.join("pid")).unwrap().trim().parse().unwrap();
    unsafe { libc::kill(pid, libc::SIGKILL) };
    let mut state = f.host.service_state(&dir).await.unwrap();
    for _ in 0..200 {
        if matches!(state, ServiceState::Exited { .. }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        state = f.host.service_state(&dir).await.unwrap();
    }
    assert_eq!(state, ServiceState::Exited { how: "退出了（退出码 7）".into() });
    let e = f.host.with_chrome(&dir, async |_| Ok(())).await.unwrap_err().to_string();
    assert!(e.contains("先重新启动"), "{e}");
    f.host.start_service(&dir).await.unwrap();
    f.host.stop_service(&dir).await.unwrap();
}

async fn pid_of(f: &Fixture, dir: &Path) -> i64 {
    f.host.with_chrome(dir, async |c| Ok(c.send("Test.args", json!({})).await?["pid"].as_i64().unwrap())).await.unwrap()
}

async fn tabs_of(f: &Fixture, dir: &Path) -> Vec<(u64, String)> {
    f.host.browser(dir).unwrap().1.tabs().await.into_iter().map(|t| (t.number, t.url)).collect()
}

/// 一个项目一个浏览器：两个工作区和提出人各用各的标签页，崩了能重开，工作区结束不影响别人。
#[tokio::test(flavor = "multi_thread")]
async fn a_project_shares_one_browser_and_everyone_has_their_own_tabs() {
    let f = Fixture::new();
    let (a, b) = (f.space("001", SERVE, 30), f.space("v1", SERVE, 30));
    assert!(f.host.with_chrome(&a, async |_| Ok(())).await.unwrap_err().to_string().contains("还没有启动"));
    let (ua, ub) = (f.host.start_service(&a).await.unwrap().url, f.host.start_service(&b).await.unwrap().url);
    assert!(f.host.with_chrome(&a, async |_| Ok(())).await.unwrap_err().to_string().contains("Chrome for Testing"), "没装时说明放哪");
    f.install(FAKE_CHROME);

    let first = pid_of(&f, &a).await;
    assert_eq!((pid_of(&f, &a).await, pid_of(&f, &b).await, pid_of(&f, &f.me()).await), (first, first, first), "都是同一个");
    assert!(f.profile().is_dir());
    f.host.with_chrome(&a, async |c| c.open(&format!("{ua}a")).await).await.unwrap();
    let e = f.host.with_chrome(&a, async |c| c.open(&ub).await).await.unwrap_err().to_string();
    assert!(e.contains("只能打开本工作区的地址"), "AI 去不了别人的产品：{e}");
    f.host.with_chrome(&b, async |c| c.open(&ub).await).await.unwrap();
    f.host.go(&f.me(), &Go::NewTab { url: "example.com/a".into(), private: false }).await.unwrap();
    assert_eq!((tabs_of(&f, &a).await, tabs_of(&f, &b).await, tabs_of(&f, &f.me()).await), (vec![(2, format!("{ua}a"))], vec![(3, ub.clone())], vec![(1, "https://example.com/a".into())]), "提出人哪里都能去");
    assert!(f.host.with_chrome(&a, async |c| c.close_tab(3).await).await.is_err() && f.host.with_chrome(&a, async |c| c.switch_tab(1)).await.is_err(), "碰不到别人的");
    assert!(f.host.go(&a, &Go::NewTab { url: String::new(), private: false }).await.is_err());

    // 提出人看得到 AI 开着什么、是不是正在执行
    let hold = f.host.hold(&a).unwrap();
    let seen = f.host.overview(&f.me()).await.unwrap();
    assert_eq!(seen.others.iter().map(|o| (o.workspace.as_str(), o.title.as_str(), o.working)).collect::<Vec<_>>(), [("001", format!("{ua}a").as_str(), true), ("v1", ub.as_str(), false)]);
    drop(hold);

    // 一个工作区结束：只关它的标签页和服务，浏览器和数据是大家的
    release(f.tmp.path(), &b).await.unwrap();
    assert!(alive(first) && f.profile().is_dir() && f.host.records.port("demo-1/v1").is_none());
    assert_eq!((tabs_of(&f, &a).await.len(), f.host.overview(&f.me()).await.unwrap().others.len()), (1, 1));

    let e = f.host.with_chrome(&a, async |c| c.send("Test.die", json!({})).await).await.unwrap_err().to_string();
    assert!(e.contains("已经关闭"), "崩溃时马上报出来，不等超时：{e}");
    let second = pid_of(&f, &a).await;
    assert!(second != first && pid_of(&f, &f.me()).await == second);

    release_project(f.tmp.path(), a.parent().unwrap()).await.unwrap();
    assert!(!alive(second) && !f.tmp.path().join(PROFILES).join("demo-1").exists());
    assert_eq!(f.host.service_state(&a).await.unwrap(), ServiceState::Unconfirmed { command: SERVE.into() });
    release(f.tmp.path(), &a).await.unwrap();
}

async fn private_of(f: &Fixture, dir: &Path) -> Vec<Option<String>> {
    f.host.browser(dir).unwrap().1.tabs().await.into_iter().map(|t| t.private).collect()
}

/// 无痕标签页：AI 的这一轮结束就关掉，普通的留着；提出人的关完就没了，不记进下次要开的页面。
#[tokio::test(flavor = "multi_thread")]
async fn private_tabs_end_with_the_run() {
    let f = Fixture::new();
    f.install(FAKE_CHROME);
    let a = f.space("001", SERVE, 30);
    f.host.start_service(&a).await.unwrap();
    let access = f.host.grant(&a).await.unwrap();
    let t = async |args: serde_json::Value| tool(&access, "browser_tabs", args).await;
    f.host.with_chrome(&a, async |c| { c.new_private_tab("A").await?; c.new_private_tab("B").await?; c.new_private_tab("A").await }).await.unwrap();
    let name = |n: &str| Some(n.to_string());
    assert_eq!(private_of(&f, &a).await, [None, name("A"), name("B"), name("A")]);
    let list = t(json!({"action": "list"})).await.unwrap();
    assert!(list.lines().filter(|l| l.contains("无痕 A")).count() == 2 && list.contains("无痕 B"), "{list}");
    drop(access);
    assert_eq!(private_of(&f, &a).await, [None], "马上就不算数了");

    let me = f.me();
    f.host.go(&me, &Go::NewTab { url: "https://example.com/".into(), private: false }).await.unwrap();
    f.host.go(&me, &Go::NewTab { url: "https://example.com/secret".into(), private: true }).await.unwrap();
    assert_eq!(private_of(&f, &me).await, [None, name("无痕")]);
    f.host.sweep_idle(Duration::ZERO).await;
    f.host.show_browser(&me).await.unwrap();
    assert_eq!(tabs_of(&f, &me).await, [(1, "https://example.com/".into())], "无痕的不会再开出来");
    f.host.sweep_idle(Duration::ZERO).await;
}

/// 提出人的标签页和普通浏览器一样：没有产品服务也能用，关掉最后一个会补一个空白的，关了再开还在。
#[tokio::test(flavor = "multi_thread")]
async fn a_person_can_use_the_browser_without_any_product() {
    let f = Fixture::new();
    f.install(FAKE_CHROME);
    let me = f.me();
    f.host.show_browser(&me).await.unwrap();
    f.host.go(&me, &Go::NewTab { url: "localhost:8088/x".into(), private: false }).await.unwrap();
    f.host.go(&me, &Go::NewTab { url: "https://example.com/".into(), private: false }).await.unwrap();
    assert_eq!(tabs_of(&f, &me).await, [(1, "http://localhost:8088/x".into()), (2, "https://example.com/".into())]);
    f.host.sweep_idle(Duration::ZERO).await;
    assert!(f.host.browser(&me).is_err(), "没人用就关掉");
    f.host.show_browser(&me).await.unwrap();
    assert_eq!(tabs_of(&f, &me).await.into_iter().map(|t| t.1).collect::<Vec<_>>(), ["http://localhost:8088/x", "https://example.com/"], "再开时回到上次的页面");
    f.host.go(&me, &Go::CloseTab { number: Some(1) }).await.unwrap();
    f.host.go(&me, &Go::CloseTab { number: None }).await.unwrap();
    assert_eq!(tabs_of(&f, &me).await, [(3, "about:blank".into())]);
}

#[tokio::test(flavor = "multi_thread")]
async fn at_most_three_projects_have_a_browser_and_idle_ones_make_room() {
    let f = Fixture::new();
    f.install(FAKE_CHROME);
    let dirs: Vec<PathBuf> = ["a-1", "b-2", "c-3", "d-4"].iter().map(|p| f.tmp.path().join("worktrees").join(p).join(PERSON)).collect();
    let mut pids = Vec::new();
    for dir in &dirs[..3] {
        pids.push(pid_of(&f, dir).await);
    }
    let holds: Vec<Hold> = dirs[..3].iter().map(|d| f.host.hold(d).unwrap()).collect();
    let e = f.host.with_chrome(&dirs[3], async |_| Ok(())).await.unwrap_err().to_string();
    assert!(e.contains("都在用"), "{e}");
    let mut holds = holds.into_iter();
    drop(holds.next());
    pid_of(&f, &dirs[3]).await;
    assert!(!alive(pids[0]) && alive(pids[1]) && alive(pids[2]), "只关没人用的那个");

    // 在用的不因为闲置被关；放手后才关，数据留着
    f.host.sweep_idle(Duration::ZERO).await;
    assert!(alive(pids[1]));
    drop(holds);
    f.host.sweep_idle(Duration::from_secs(600)).await;
    assert!(alive(pids[1]), "刚放手的还不算闲置");
    f.host.sweep_idle(Duration::ZERO).await;
    assert!(!alive(pids[1]) && !alive(pids[2]) && f.tmp.path().join(PROFILES).join("b-2").join(SHARED).is_dir());
}

/// 以前每个工作区一份浏览器数据：测试那份（提出人登录过的）改作共用的，别的不要了；没删完的接着删。
#[test]
fn old_browser_data_becomes_the_shared_one_at_start() {
    let tmp = tempfile::tempdir().unwrap();
    let at = |name: &str| tmp.path().join(PROFILES).join(name);
    for name in ["demo-1/001", "demo-1/aitest", "new-2/shared", ".gone-old-3/shared"] {
        std::fs::create_dir_all(at(name)).unwrap();
    }
    std::fs::write(at("demo-1/aitest/Cookies"), "登录").unwrap();
    std::fs::create_dir_all(tmp.path().join("logins")).unwrap();
    host(tmp.path()).unwrap();
    assert_eq!(std::fs::read_to_string(at("demo-1/shared/Cookies")).unwrap(), "登录");
    assert!(!at("demo-1/001").exists() && !at("demo-1/aitest").exists() && at("new-2/shared").exists() && !at(".gone-old-3").exists() && !tmp.path().join("logins").exists());
}

/// 真的 Chrome：`CREWFORGE_TEST_CHROME=<chrome-mac-arm64 所在的目录> cargo test -p crewforge-engine real_chrome -- --ignored`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "要本机有 Chrome for Testing"]
async fn real_chrome_stays_inside_its_workspace_and_remembers_the_login() {
    let f = Fixture::new();
    f.real_chrome();
    let (a, b) = (f.space("001", "exec python3 -u server.py", 30), f.space("v1", "exec python3 -u server.py", 30));
    for dir in [&a, &b] {
        std::fs::write(dir.join("server.py"), r#"
import http.server, os
class H(http.server.SimpleHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/away":
            self.send_response(302); self.send_header("Location", "http://127.0.0.1:9/"); self.end_headers(); return
        super().do_GET()
http.server.ThreadingHTTPServer(("127.0.0.1", int(os.environ["PORT"])), H).serve_forever()
"#).unwrap();
    }
    let (ua, ub) = (f.host.start_service(&a).await.unwrap().url, f.host.start_service(&b).await.unwrap().url);
    std::fs::write(a.join("index.html"), format!("<title>001</title><body><a id=out href='{ub}'>x</a><iframe src='{ub}'></iframe>")).unwrap();
    let eval = async |c: &Chrome, js: &str| -> Result<serde_json::Value> { Ok(c.send("Runtime.evaluate", json!({"expression": js, "returnByValue": true, "awaitPromise": true, "userGesture": true})).await?["result"]["value"].clone()) };

    let began = Instant::now();
    f.host.with_chrome(&a, async |c| {
        println!("启动 {:?}", began.elapsed());
        c.open(&ua).await?;
        assert_eq!(eval(c, "[document.title, innerWidth, innerHeight, frames.length].join()").await?, "001,1280,800,1");
        assert!(c.take_blocked().is_none(), "页面里嵌的框架不拦");
        eval(c, "localStorage.login = 'yes'; document.cookie = 'who=a; max-age=9999'").await?;

        for (how, js) in [("点链接", "document.getElementById('out').click()"), ("脚本跳转", "location.href = document.getElementById('out').href"), ("新标签页", "void window.open(document.getElementById('out').href)")] {
            eval(c, js).await?;
            let mut blocked = None;
            for _ in 0..100 {
                blocked = c.take_blocked();
                if blocked.is_some() { break; }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert_eq!(blocked.as_deref(), Some(ub.as_str()), "{how}");
            c.open(&ua).await?;
        }
        // 页面里 target=_blank 的链接要真的开出新标签页；指到别处的照样拦
        for attr in ["target=_blank", "target=_blank rel='noopener noreferrer'"] {
            c.open(&ua).await?;
            let before = c.tabs().await.len();
            eval(c, &format!("document.body.insertAdjacentHTML('beforeend', \"<a id=n {attr} href='{ua}'>n</a>\"), document.getElementById('n').click()").replace("{attr}", attr)).await?;
            for _ in 0..100 {
                if c.tabs().await.len() > before { break; }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert_eq!(c.tabs().await.len(), before + 1, "{attr}");
        }
        c.open(&ua).await?;
        eval(c, &format!("document.body.insertAdjacentHTML('beforeend', \"<a id=away target=_blank href='{ub}'>n</a>\"), document.getElementById('away').click()")).await?;
        let mut blocked = None;
        for _ in 0..100 {
            blocked = c.take_blocked();
            if blocked.is_some() { break; }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(blocked.as_deref(), Some(ub.as_str()), "新标签页指到别处");
        // 单页应用里换了地址，后退回得去
        c.open(&ua).await?;
        eval(c, "history.pushState(null, '', '/second')").await?;
        assert!(c.history(-1).await?);
        c.settle().await?;
        assert_eq!(eval(c, "location.pathname").await?, "/");
        let e = c.open(&format!("{ua}away")).await.unwrap_err().to_string();
        assert!(e.contains("已经拦下：http://127.0.0.1:9/"), "服务端跳转：{e}");
        Ok(())
    }).await.unwrap();

    f.host.with_chrome(&b, async |c| { c.open(&ub).await?; assert_eq!(eval(c, "document.title").await?, "v1"); Ok(()) }).await.unwrap();
    // 关掉再开，登录状态还在
    f.host.sweep_idle(Duration::ZERO).await;
    assert_eq!(f.host.start_service(&a).await.unwrap().url, ua);
    f.host.with_chrome(&a, async |c| { c.open(&ua).await?; assert_eq!(eval(c, "localStorage.login + document.cookie").await?, "yeswho=a"); Ok(()) }).await.unwrap();
    release_project(f.tmp.path(), a.parent().unwrap()).await.unwrap();
    assert!(!f.profile().exists());
}

/// 像 CLI 那样调一次：返回状态码和回应。
async fn ask(access: &Access, token: Option<&str>, message: serde_json::Value) -> (u16, serde_json::Value) {
    let config: serde_json::Value = serde_json::from_str(&access.claude_config()).unwrap();
    let server = &config["mcpServers"]["crewforge"];
    let at = server["url"].as_str().unwrap().trim_start_matches("http://").trim_end_matches("/mcp").to_string();
    let auth = token.map_or(server["headers"]["Authorization"].as_str().unwrap().to_string(), |t| format!("Bearer {t}"));
    tokio::task::spawn_blocking(move || {
        use std::io::{Read, Write};
        let body = message.to_string();
        let mut s = std::net::TcpStream::connect(&at).unwrap();
        write!(s, "POST /mcp HTTP/1.1\r\nHost: {at}\r\nAuthorization: {auth}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        let mut text = String::new();
        s.read_to_string(&mut text).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        (head.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_str(body).unwrap_or_default())
    })
    .await
    .unwrap()
}

/// 调一个工具：成功是 Ok(文字)，工具报错是 Err(文字)；图片返回 base64。
async fn tool(access: &Access, name: &str, args: serde_json::Value) -> Result<String, String> {
    let (status, reply) = ask(access, None, json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}})).await;
    assert_eq!(status, 200);
    let one = &reply["result"]["content"][0];
    let text = one["text"].as_str().or(one["data"].as_str()).unwrap_or_else(|| panic!("{reply}")).to_string();
    if reply["result"]["isError"] == true { Err(text) } else { Ok(text) }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_opens_only_its_own_workspace_and_ends_with_the_run() {
    let f = Fixture::new();
    f.install(FAKE_CHROME);
    let (a, b) = (f.space("001", SERVE, 30), f.space("v1", SERVE, 30));
    let bare = f.bare("002", "别的命令", 30);
    assert_eq!((f.host.ready(&a).await, f.host.ready(&bare).await), ((true, false), (false, false)), "没确认过的不给工具");
    let (ta, tb) = (f.host.grant(&a).await.unwrap(), f.host.grant(&b).await.unwrap());

    let (_, hello) = ask(&ta, None, json!({"jsonrpc": "2.0", "id": 7, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}})).await;
    assert_eq!((&hello["id"], &hello["result"]["protocolVersion"]), (&json!(7), &json!("2025-06-18")));
    assert!(hello["result"]["instructions"].as_str().unwrap().contains("service_start"));
    assert_eq!(ask(&ta, None, json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await.0, 202);
    let (_, list) = ask(&ta, None, json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})).await;
    assert!(list["result"]["tools"].as_array().unwrap().iter().all(|t| t["inputSchema"]["properties"].as_object().unwrap().keys().all(|k| k != "workspace")));
    assert_eq!(ask(&ta, Some("猜的"), json!({"id": 1})).await.0, 401);

    assert!(tool(&ta, "browser_open", json!({})).await.unwrap_err().contains("先启动它"));
    let (sa, sb) = tokio::join!(tool(&ta, "service_start", json!({})), tool(&tb, "service_start", json!({})));
    let (sa, sb) = (sa.unwrap(), sb.unwrap());
    assert!(sa.contains("正在运行：http://127.0.0.1:") && sa != sb);
    assert!(tool(&ta, "service_logs", json!({})).await.unwrap().contains(sa.lines().next().unwrap().trim_start_matches("产品服务")));
    assert!(tool(&ta, "browser_open", json!({"url": "http://127.0.0.1:1/"})).await.unwrap_err().contains("只能打开本工作区的地址"));
    assert!(tool(&ta, "browser_click", json!({})).await.unwrap_err().contains("编号"));
    let e = tool(&ta, "browser_open", json!({"path": "/a"})).await.unwrap_err();
    assert!(e.contains("没有参数 path") && e.contains("url"), "写错的参数不能悄悄忽略：{e}");
    assert!(tool(&ta, "browser_click", json!({"ref": "4"})).await.unwrap_err().contains("browser_read"), "写成文字的编号也认");
    assert!(tool(&ta, "没有的", json!({})).await.unwrap_err().contains("没有这个工具"));

    // 执行中的不算闲置；结束后凭证失效，服务留着给人看，过一会才收
    f.host.sweep_idle(Duration::ZERO).await;
    assert!(matches!(f.host.service_state(&a).await.unwrap(), ServiceState::Running { .. }));
    let secret = serde_json::from_str::<serde_json::Value>(&ta.claude_config()).unwrap()["mcpServers"]["crewforge"]["headers"]["Authorization"].as_str().unwrap()[7..].to_string();
    assert_eq!(ask(&tb, Some(&secret), json!({"id": 1, "method": "ping"})).await.0, 200);
    drop(ta);
    assert_eq!(ask(&tb, Some(&secret), json!({"id": 1, "method": "ping"})).await.0, 401);
    assert!(matches!(f.host.service_state(&a).await.unwrap(), ServiceState::Running { .. }));
    f.host.sweep_idle(Duration::ZERO).await;
    assert_eq!(f.host.service_state(&a).await.unwrap(), ServiceState::Stopped);
    assert!(tool(&tb, "service_stop", json!({})).await.is_ok());
}

const SHOP: &str = r#"<!doctype html><meta charset=utf8><title>商店</title><style>#cover{position:fixed;left:0;top:700px;width:300px;height:100px;background:#eee}</style>
<h1>我的订单</h1>
<div id=plain style="cursor:pointer;width:80px" onclick="out.textContent='点了普通文字'">普通按钮</div>
<form onsubmit="event.preventDefault();out.textContent='提交 '+n.value+'/'+city.value+'/'+day.value+'/'+agree.checked">
<label>姓名 <input id=n value="旧名字"></label>
<label>城市 <select id=city><option value=bj>北京</option><option value=sh>上海</option></select></label>
<label>日期 <input id=day type=date></label>
<label>同意 <input id=agree type=checkbox></label>
<label>密码 <input type=password value="secret-9"></label><button>提交</button></form>
<div id=edit contenteditable aria-label="备注" role=textbox>原来的</div>
<button onclick="out.textContent=confirm('真的删除？')?'删了':'没删'">删除</button>
<button onclick="out.textContent='你好 '+prompt('叫什么')">问名字</button>
<button onclick="console.error('算错了',{a:1});fetch('/没有');setTimeout(()=>{throw new Error('炸了')})">出错</button>
<button onclick="window.open('/two.html')">新窗口</button>
<button style="position:fixed;left:20px;top:720px">被挡住的</button><div id=cover>横幅</div>
<iframe src="/frame.html" title="小窗"></iframe>
<p id=out></p><div style="height:3000px"></div><p>页尾</p>"#;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "要本机有 Chrome for Testing"]
async fn real_chrome_can_be_read_and_operated_like_a_person_would() {
    let f = Fixture::new();
    f.real_chrome();
    let dir = f.space("001", SERVE, 30);
    std::fs::write(dir.join("index.html"), SHOP).unwrap();
    std::fs::write(dir.join("two.html"), "<meta charset=utf8><title>第二页</title><p>新窗口的内容</p><button onclick='window.close()'>关掉</button>").unwrap();
    std::fs::write(dir.join("frame.html"), "<meta charset=utf8><button onclick=\"this.textContent='框里点到了'\">框里的按钮</button>").unwrap();
    std::fs::write(dir.join("hello.html"), "<meta charset=utf8><title>弹</title><script>alert('一打开就弹')</script><p>弹完了</p>").unwrap();
    let access = f.host.grant(&dir).await.unwrap();
    let t = async |name: &str, args: serde_json::Value| tool(&access, name, args).await;
    t("service_start", json!({})).await.unwrap();
    println!("{}", t("browser_open", json!({})).await.unwrap());
    let page = t("browser_read", json!({})).await.unwrap();
    println!("{page}");
    assert!(page.contains("标题“我的订单”") && page.contains("框里的按钮") && page.contains("值“旧名字”") && !page.contains("secret-9"), "密码不给看");
    // 按文字找编号，每次操作前重新读
    let find = async |what: &str| -> serde_json::Value {
        let page = t("browser_read", json!({})).await.unwrap();
        let line = page.lines().find(|l| l.starts_with('[') && l.contains(what)).unwrap_or_else(|| panic!("没有 {what}：{page}"));
        json!({"ref": line[1..].split(']').next().unwrap().parse::<u64>().unwrap()})
    };
    let click = async |what: &str| t("browser_click", find(what).await).await;
    let fill = async |what: &str, text: &str| { let mut a = find(what).await; a["text"] = json!(text); t("browser_type", a).await };
    let shows = async |what: &str| { let page = t("browser_read", json!({})).await.unwrap(); assert!(page.contains(what), "要有 {what}：{page}") };

    assert!(click("普通按钮").await.unwrap().contains("点了 普通按钮"));
    shows("点了普通文字").await;
    fill("框“姓名”", "张三").await.unwrap();
    fill("框“城市”", "上海").await.unwrap();
    assert!(fill("框“城市”", "火星").await.unwrap_err().contains("有：北京、上海"));
    fill("框“日期”", "2026-12-28").await.unwrap();
    assert!(fill("框“日期”", "明天").await.unwrap_err().contains("格式不对"));
    click("复选框“同意”").await.unwrap();
    fill("框“姓名”", "李四").await.unwrap();
    t("browser_key", json!({"key": "Enter"})).await.unwrap();
    shows("提交 李四/sh/2026-12-28/true").await;
    fill("框“姓名”", "").await.unwrap();
    click("按钮“提交”").await.unwrap();
    shows("提交 /sh/").await;
    fill("框“备注”", "新的备注").await.unwrap();
    shows("新的备注").await;
    assert!(!t("browser_read", json!({})).await.unwrap().contains("原来的"));

    let asked = click("按钮“删除”").await.unwrap();
    assert!(asked.contains("确认框") && asked.contains("真的删除？"), "{asked}");
    assert!(t("browser_read", json!({})).await.unwrap_err().contains("browser_dialog"), "弹着框时说明要先处理，不能卡住");
    assert!(t("browser_dialog", json!({"accept": false})).await.unwrap().contains("取消"));
    shows("没删").await;
    click("问名字").await.unwrap();
    t("browser_dialog", json!({"accept": true, "text": "王五"})).await.unwrap();
    shows("你好 王五").await;
    assert!(t("browser_dialog", json!({"accept": true})).await.is_err());

    t("browser_problems", json!({})).await.unwrap();
    assert!(click("出错").await.unwrap().contains("条新的报错"));
    let problems = t("browser_problems", json!({})).await.unwrap();
    assert!(problems.contains("控制台报错：算错了") && problems.contains("请求返回 404") && problems.contains("炸了"), "{problems}");
    assert_eq!(t("browser_problems", json!({})).await.unwrap(), "没有新的报错");

    // 画布里的东西按位置点、悬停、拖；页面自己发的请求看得到返回
    f.host.with_chrome(&dir, async |c| c.eval("(() => { const d = document.createElement('canvas'); d.width = 300; d.height = 200; d.style = 'position:fixed;left:600px;top:300px;background:#ccc;z-index:9'; d.did = []; for (const k of ['mousemove', 'click', 'mousedown', 'mouseup']) d.addEventListener(k, (e) => { if (d.did.at(-1) !== k) d.did.push(k); d.last = e.offsetX + ',' + e.offsetY; out.textContent = d.did.join('>') + ' ' + d.last; }); document.body.append(d); fetch('/frame.html?kline=1'); })()").await).await.unwrap();
    t("browser_hover", json!({"x": 650, "y": 350})).await.unwrap();
    shows("mousemove 50,50").await;
    t("browser_click", json!({"x": 660, "y": 360})).await.unwrap();
    shows("mousemove>mousedown>mouseup>click 60,60").await;
    t("browser_drag", json!({"x": 650, "y": 350, "x2": 800, "y2": 400})).await.unwrap();
    shows("200,100").await;
    let calls = t("browser_requests", json!({"contains": "kline"})).await.unwrap();
    assert!(calls.contains("200 GET") && calls.lines().count() == 1, "{calls}");
    let number: u64 = calls[1..].split(']').next().unwrap().parse().unwrap();
    assert!(t("browser_requests", json!({"body": number})).await.unwrap().contains("框里的按钮"));
    f.host.with_chrome(&dir, async |c| c.eval("document.querySelector('canvas').remove()").await).await.unwrap();

    let covered = click("被挡住的").await.unwrap_err();
    assert!(covered.contains("盖着") && covered.contains("横幅"), "{covered}");
    click("框里的按钮").await.unwrap();
    shows("框里点到了").await;

    let old = find("按钮“删除”").await;
    assert!(click("新窗口").await.unwrap().contains("2 个标签页"));
    let tabs = t("browser_tabs", json!({"action": "list"})).await.unwrap();
    assert!(tabs.contains("[2] 商店") && tabs.contains("[3] 第二页") && !tabs.contains("[1]") && tabs.lines().last().unwrap().contains("← 现在"), "{tabs}");
    assert!(t("browser_click", old.clone()).await.unwrap_err().contains("重新读"), "换了页面，旧编号不能用");
    shows("新窗口的内容").await;
    click("关掉").await.unwrap();
    shows("我的订单").await;

    t("browser_scroll", json!({"direction": "down"})).await.unwrap();
    assert!(!t("browser_read", json!({})).await.unwrap().contains("滚动位置：0 /"));
    let picture = t("browser_screenshot", json!({})).await.unwrap();
    assert!(picture.starts_with("/9j/") && picture.len() > 5000);

    let old = find("按钮“删除”").await;
    let opened = t("browser_open", json!({"url": "hello.html"})).await.unwrap();
    assert!(opened.contains("一打开就弹"), "{opened}");
    t("browser_dialog", json!({"accept": true})).await.unwrap();
    assert!(t("browser_click", old).await.unwrap_err().contains("重新读"));
    shows("弹完了").await;
    release(f.tmp.path(), &dir).await.unwrap();
}

fn click_at(x: f64, y: f64) -> Vec<Input> {
    serde_json::from_value(json!([
        {"kind": "mouse", "phase": "move", "x": x, "y": y, "button": "none", "buttons": 0, "clicks": 0, "modifiers": 0},
        {"kind": "mouse", "phase": "down", "x": x, "y": y, "button": "left", "buttons": 1, "clicks": 1, "modifiers": 0},
        {"kind": "mouse", "phase": "up", "x": x, "y": y, "button": "left", "buttons": 0, "clicks": 1, "modifiers": 0},
    ]))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_clicking_does_not_stop_the_model() {
    let f = Fixture::new();
    f.install(FAKE_CHROME);
    let dir = f.space("001", SERVE, 30);
    assert!(f.host.overview(&dir).await.unwrap().page.is_none());
    f.host.start_service(&dir).await.unwrap();
    assert!(f.host.input(&dir, &[]).await.is_err(), "浏览器没开时说明原因");
    pid_of(&f, &dir).await;
    let access = f.host.grant(&dir).await.unwrap();

    f.host.input(&dir, &click_at(1.0, 1.0)).await.unwrap();
    let began = Instant::now();
    tool(&access, "browser_problems", json!({})).await.unwrap();
    assert!(began.elapsed() < Duration::from_secs(2), "AI 主导：人点了也不停下来等");
    drop(access);

    // 有人看着的浏览器不算闲置
    f.host.overview(&dir).await.unwrap();
    f.host.sweep_idle(Duration::ZERO).await;
    assert!(f.host.overview(&dir).await.unwrap().page.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_start_stays_visible_until_the_next_try() {
    let f = Fixture::new();
    let dir = f.space("001", "echo 缺依赖; exit 3", 30);
    f.host.start_service(&dir).await.unwrap_err();
    let shown = f.host.overview(&dir).await.unwrap();
    assert!(matches!(&shown.service, ServiceState::Failed { why } if why.contains("退出码 3")) && shown.log.contains("缺依赖"));
    f.host.stop_service(&dir).await.unwrap();
    assert_eq!(f.host.service_state(&dir).await.unwrap(), ServiceState::Stopped);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "要本机有 Chrome for Testing"]
async fn real_chrome_has_viewports_choices_files_and_elements() {
    let f = Fixture::new();
    f.real_chrome();
    let me = f.me();
    f.host.show_browser(&me).await.unwrap();
    f.host.resize_browser(&me, 900, 700).await.unwrap();
    let js = async |script: &str| f.host.with_chrome(&me, async |c| c.eval(script).await).await.unwrap();
    js("document.head.innerHTML = '<meta name=viewport content=\"width=device-width,initial-scale=1\">'; document.body.style.margin = 0").await;
    js("document.body.innerHTML = '<select id=s style=\"position:fixed;left:0;top:0;width:200px;height:40px\"><option>甲</option><option>乙</option></select><input id=f type=file style=\"position:fixed;left:0;top:60px;width:200px;height:40px\"><a id=d download=\"表.txt\" href=\"data:text/plain,hi\" style=\"position:fixed;left:0;top:120px\">下载</a>'").await;

    // 视口和深浅色
    f.host.set_view(&me, Some("mobile"), Some("dark")).await.unwrap();
    let seen = "innerWidth + 'x' + innerHeight + ' ' + matchMedia('(prefers-color-scheme: dark)').matches";
    assert_eq!(js(seen).await, "390x844 true");
    f.host.resize_browser(&me, 800, 600).await.unwrap();
    assert_eq!(js(seen).await, "390x844 true", "选了视口就不跟着面板");
    f.host.set_view(&me, Some("auto"), Some("light")).await.unwrap();
    assert_eq!(js(seen).await, "800x600 false");

    // 下拉框
    assert!(f.host.choices(&me).await.unwrap().is_none());
    f.host.input(&me, &click_at(100.0, 20.0)).await.unwrap();
    let found = f.host.choices(&me).await.unwrap().expect("点了下拉框");
    assert_eq!((found.options, found.selected), (vec!["甲".to_string(), "乙".to_string()], 0));
    js("window.changed = 0; document.getElementById('s').onchange = () => window.changed++").await;
    f.host.choose(&me, 1).await.unwrap();
    assert_eq!(js("document.getElementById('s').value + window.changed").await, "乙1");

    // 指着的是哪个元素
    let at = f.host.element_at(&me, 100.0, 20.0).await.unwrap().expect("有元素");
    assert_eq!((at.tag.as_str(), at.selector.as_str(), at.width), ("select", "#s", 200.0));

    // 上传：页面要文件时记下来，给了就进输入框
    let waiting = async || f.host.overview(&me).await.unwrap().page.unwrap();
    f.host.input(&me, &click_at(40.0, 80.0)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(waiting().await.chooser, Some(false));
    let file = f.tmp.path().join("a.txt");
    std::fs::write(&file, "x").unwrap();
    f.host.give_files(&me, &[file.display().to_string()]).await.unwrap();
    assert_eq!(js("document.getElementById('f').files[0].name").await, "a.txt");
    assert_eq!(waiting().await.chooser, None);

    // 下载
    f.host.input(&me, &click_at(10.0, 128.0)).await.unwrap();
    let mut got = Vec::new();
    for _ in 0..30 {
        got = waiting().await.downloads;
        if !got.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(std::fs::read_to_string(got.first().expect("下载下来了")).unwrap(), "hi");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "要本机有 Chrome for Testing"]
async fn real_chrome_shows_pictures_and_takes_a_persons_input() {
    let f = Fixture::new();
    f.real_chrome();
    let dir = f.space("001", SERVE, 30);
    std::fs::write(dir.join("index.html"), "<!doctype html><meta charset=utf8><title>首页</title><style>*{margin:0}</style><input id=i style='position:absolute;left:0;top:0;width:200px;height:40px'><button style='position:absolute;left:0;top:100px;width:200px;height:40px' onclick=\"document.body.style.background='red';document.title=i.value\">变红</button><a href=two.html style='position:absolute;left:0;top:200px;width:200px;height:40px;display:block'>第二页</a>").unwrap();
    std::fs::write(dir.join("two.html"), "<!doctype html><meta charset=utf8><title>第二页</title>二").unwrap();
    f.host.start_service(&dir).await.unwrap();
    f.host.show_browser(&dir).await.unwrap();
    let page = async || f.host.overview(&dir).await.unwrap().page.unwrap();
    assert_eq!(page().await.title, "首页");

    let (first, data, _) = f.host.frame(&dir, 0).await.unwrap().expect("刚开始看就要有画面");
    assert!(data.starts_with("/9j/"));
    // 可能还有一两帧没画完的，之后没有变化就没有新画面
    let mut last = first;
    while let Some((n, ..)) = f.host.frame(&dir, last).await.unwrap() { last = n; }
    f.host.input(&dir, &click_at(100.0, 20.0)).await.unwrap();
    let spot = f.host.pointer(&dir).unwrap().expect("点过就知道点在哪");
    assert!(spot.n >= 1 && (spot.x, spot.y) == (100.0, 20.0), "{spot:?}");
    let typed = json!([{"kind": "compose", "text": "ni"}, {"kind": "compose", "text": "ni hao"}, {"kind": "insert", "text": "你好"},
        {"kind": "key", "down": true, "key": "a", "code": "KeyA", "virtual_key": 65, "modifiers": 0, "text": "a"}, {"kind": "key", "down": false, "key": "a", "code": "KeyA", "virtual_key": 65, "modifiers": 0, "text": ""}]);
    f.host.input(&dir, &serde_json::from_value::<Vec<Input>>(typed).unwrap()).await.unwrap();
    let all = json!([{"kind": "key", "down": true, "key": "a", "code": "KeyA", "virtual_key": 65, "modifiers": 4, "text": ""}]);
    f.host.input(&dir, &serde_json::from_value::<Vec<Input>>(all).unwrap()).await.unwrap();
    assert_eq!(f.host.copy(&dir, false).await.unwrap(), "你好a", "中文、普通按键、全选、复制");
    let began = Instant::now();
    f.host.input(&dir, &click_at(100.0, 120.0)).await.unwrap();
    let (next, ..) = f.host.frame(&dir, last).await.unwrap().expect("点了要有新画面");
    println!("点击到新画面 {:?}", began.elapsed());
    assert!(next > last);
    assert_eq!(page().await.title, "你好a");
    let (again, ..) = f.host.frame(&dir, 0).await.unwrap().expect("重新打开这一页，没有变化也要马上有画面");
    assert!(again > next);

    // 页面一直在动时画面要流畅，而且真的在动
    f.host.with_chrome(&dir, async |c| c.eval("(() => { const d = document.createElement('div'); d.id = 'm'; d.style = 'position:fixed;top:400px;width:80px;height:80px;background:blue'; document.body.append(d); d.animate([{ left: '0px' }, { left: '900px' }], { duration: 3000, iterations: Infinity }); })()").await).await.unwrap();
    let (began, mut count, mut pictures) = (Instant::now(), 0, std::collections::HashSet::new());
    while began.elapsed() < Duration::from_secs(1) {
        if let Some((n, data, _)) = f.host.frame(&dir, last.max(again)).await.unwrap() { last = n; count += 1; pictures.insert(data); }
    }
    println!("一秒 {count} 帧，不同的画面 {} 张", pictures.len());
    assert!(count >= 20 && pictures.len() >= 20);
    f.host.with_chrome(&dir, async |c| c.eval("document.getElementById('m').remove()").await).await.unwrap();

    let settled = async |title: &str| {
        for _ in 0..100 {
            if page().await.title == title { return; }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("没有到 {title}：{:?}", page().await);
    };
    f.host.input(&dir, &click_at(20.0, 210.0)).await.unwrap();
    settled("第二页").await;
    f.host.go(&dir, &Go::Back).await.unwrap();
    // 恢复的是离开时的样子，标题已经改过
    settled("你好a").await;
    f.host.go(&dir, &Go::Back).await.unwrap();
    f.host.go(&dir, &Go::Open { url: "/two.html".into() }).await.unwrap();
    settled("第二页").await;
    assert!(f.host.go(&dir, &Go::Open { url: "http://127.0.0.1:9/".into() }).await.is_err() && f.host.go(&dir, &Go::CloseTab { number: None }).await.is_err());
    f.host.go(&dir, &Go::Reload).await.unwrap();
    settled("第二页").await;

    // 提出人的页面跟着面板大小，画面就是这么大；AI 的固定不变
    let me = f.me();
    f.host.show_browser(&me).await.unwrap();
    f.host.go(&me, &Go::Open { url: page().await.url }).await.unwrap();
    f.host.resize_browser(&me, 700, 1100).await.unwrap();
    let inside = async || f.host.with_chrome(&me, async |c| c.eval("innerWidth + 'x' + innerHeight").await).await.unwrap();
    assert_eq!(inside().await, "700x1100");
    let (_, data, _) = f.host.frame(&me, 0).await.unwrap().expect("改了大小要有画面");
    let size = format!("(async () => {{ const i = new Image(); i.src = 'data:image/jpeg;base64,{data}'; await i.decode(); return i.width + 'x' + i.height; }})()");
    assert_eq!(f.host.with_chrome(&me, async |c| c.eval(&size).await).await.unwrap(), "1400x2200", "两倍像素，超过浏览器窗口也要整页画出来");
    f.host.resize_browser(&dir, 700, 1100).await.unwrap();
    let theirs = async || f.host.with_chrome(&dir, async |c| c.eval("innerWidth + 'x' + innerHeight").await).await.unwrap();
    assert_eq!(theirs().await, "1280x1600", "AI 的宽度不变，高度跟面板的比例，有上限");
    let shot = f.host.with_chrome(&dir, async |c| {
        c.eval("document.body.style.height = '5000px'; document.body.insertAdjacentHTML('beforeend', '<div style=\"position:absolute;left:0;top:900px;width:200px;height:200px;background:#f00\"></div>'); scrollTo(0, 900)").await?;
        c.screenshot().await
    }).await.unwrap();
    let measure = format!("(async () => {{ const i = new Image(); i.src = 'data:image/jpeg;base64,{shot}'; await i.decode(); const c = new OffscreenCanvas(i.width, i.height).getContext('2d'); c.drawImage(i, 0, 0); const [r, g] = c.getImageData(50, 50, 1, 1).data; return i.width + 'x' + i.height + (r > 200 && g < 60 ? ' 红' : ''); }})()");
    assert_eq!(f.host.with_chrome(&dir, async |c| c.eval(&measure).await).await.unwrap(), "1280x1600 红", "给模型的截图是一倍的，截的是滚到的这一屏");
    f.host.resize_browser(&dir, 1600, 500).await.unwrap();
    assert_eq!(theirs().await, "1280x800");
    release(f.tmp.path(), &dir).await.unwrap();
}

/// 假的 xcrun：设备记在旁边的 phones.json，代劳程序是一个按同样格式回话的小服务。
const FAKE_XCRUN: &str = r##"#!/usr/bin/env python3
import fcntl, json, os, socketserver, sys, time, uuid
here = os.path.dirname(os.path.abspath(__file__)); a = sys.argv[1:]
def state(change=None):
    with open(here + "/phones.json", "a+") as f:
        fcntl.flock(f, fcntl.LOCK_EX); f.seek(0); d = json.loads(f.read() or "{}")
        if change: change(d); f.seek(0); f.truncate(); f.write(json.dumps(d))
        return d
open(here + "/calls", "a").write(" ".join(a) + "\n")
if a[0] == "simctl":
    c, u = a[1], a[2] if len(a) > 2 else ""
    if c == "list" and a[3] == "runtimes": print(json.dumps({"runtimes": [{"platform": "iOS", "version": "27.3", "isAvailable": True, "identifier": "r", "supportedDeviceTypes": [{"name": "iPhone 18 Pro", "identifier": "t"}]}]}))
    elif c == "list": print(json.dumps({"devices": {"r": [{"udid": k, "name": v["name"], "state": "Booted" if v["on"] else "Shutdown"} for k, v in state().items()]}})); print("提示", file=sys.stderr)
    elif c in ("create", "clone"):
        new = str(uuid.uuid4()).upper(); state(lambda d: d.update({new: {"name": a[2] if c == "create" else a[3], "on": False, "app": ""}})); print(new)
    elif c == "bootstatus": state(lambda d: d[u].update(on=True))
    elif c == "shutdown":
        if not state()[u]["on"]: sys.exit("Unable to shutdown device in current state: Shutdown")
        state(lambda d: d[u].update(on=False))
    elif c == "delete": state(lambda d: d.pop(u))
    elif c == "install": state(lambda d: d[u].update(app=open(a[3] + "/title").read()))
elif a[1] == "-version": print("Xcode 27.3")
elif "build-for-testing" in a:
    out = a[a.index("-derivedDataPath") + 1] + "/Build/Products"; os.makedirs(out); open(out + "/x.xctestrun", "w")
else:
    u = a[a.index("-destination") + 1][3:]; screen = {"text": "", "alert": False}
    class H(socketserver.StreamRequestHandler):
        def handle(self):
            m = json.loads(self.rfile.readline()); r = {}
            if m["token"] != os.environ["TEST_RUNNER_TOKEN"]: r = {"error": "口令不对"}
            elif m["do"] == "die": os._exit(1)
            elif m["do"] == "type": screen["text"] = m["text"]
            elif m["do"] == "tree":
                row = lambda t, l, v, y: {"type": t, "label": l, "value": v, "x": 200, "y": y, "w": 300, "h": 40, "enabled": True}
                r = {"width": 402, "height": 874, "title": state()[u]["app"], "rows": [row(48, state()[u]["app"], "", 100), row(49, "姓名", screen["text"], 200), row(9, "提交", "", 300)]}
            elif m["do"] == "shot": r = {"data": "/9j/x"}
            self.wfile.write(json.dumps(r).encode())
    socketserver.ThreadingTCPServer.allow_reuse_address = True
    socketserver.ThreadingTCPServer(("127.0.0.1", int(os.environ["TEST_RUNNER_PORT"])), H).serve_forever()
"##;

/// “编译”就是把标题写进包里。
const COMPILE: &str = "mkdir -p out/Demo.app && cp title out/Demo.app/title && cp Info.plist out/Demo.app/ && echo 编译好了";

impl Fixture {
    fn mobile(&self, name: &str, build: &str) -> PathBuf {
        let xcrun = self.tmp.path().join("xcrun");
        std::fs::write(&xcrun, FAKE_XCRUN).unwrap();
        std::fs::set_permissions(&xcrun, std::fs::Permissions::from_mode(0o755)).unwrap();
        let dir = self.tmp.path().join("worktrees/demo-1").join(name);
        std::fs::create_dir_all(dir.join("app")).unwrap();
        std::fs::write(dir.join(MOBILE_FILE), json!({"dir": "app", "build": build, "app": "out/Demo.app"}).to_string()).unwrap();
        std::fs::write(dir.join("app/title"), format!("{name}的应用")).unwrap();
        std::fs::write(dir.join("app/Info.plist"), r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>a.b</string><key>CFBundleExecutable</key><string>Demo</string></dict></plist>"#).unwrap();
        dir
    }

    /// (名字, 开没开)，不含底板
    fn devices(&self) -> Vec<(String, bool)> {
        let text = std::fs::read_to_string(self.tmp.path().join("phones.json")).unwrap_or_default();
        let all: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        let mut found: Vec<_> = all.as_object().into_iter().flatten().map(|(_, d)| (d["name"].as_str().unwrap().rsplit('-').next().unwrap().to_string(), d["on"] == true)).filter(|(n, _)| n != "base").collect();
        found.sort();
        found
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_workspace_builds_and_runs_on_its_own_phone() {
    let f = Fixture::new();
    let (a, b) = (f.mobile("001", COMPILE), f.mobile("v1", COMPILE));
    assert_eq!(f.host.phone_state(&a).unwrap(), PhoneState::Unconfirmed { command: COMPILE.into() });
    assert!(f.host.run_app(&a).await.unwrap_err().to_string().contains("没有经过提出人确认"));
    assert!(f.devices().is_empty(), "没确认就什么都不做");
    f.host.confirm_mobile_shown(&a, COMPILE).unwrap();
    assert_eq!(f.host.ready(&a).await, (false, true));
    let (ta, tb) = (f.host.grant(&a).await.unwrap(), f.host.grant(&b).await.unwrap());
    let (_, list) = ask(&ta, None, json!({"id": 1, "method": "tools/list"})).await;
    assert!(list["result"]["tools"].as_array().unwrap().iter().all(|t| t["name"].as_str().unwrap().starts_with("app_")), "没有网页就不给浏览器工具");
    assert!(tool(&ta, "app_read", json!({})).await.unwrap_err().contains("先用 app_run"));

    let early = async {
        while !matches!(f.host.phone_state(&a).unwrap(), PhoneState::Working { .. }) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tool(&ta, "app_read", json!({})).await
    };
    let (ra, rb, early) = tokio::join!(tool(&ta, "app_run", json!({})), tool(&tb, "app_run", json!({})), early);
    assert!(early.unwrap().contains("001的应用"), "还在准备时来读，等好了再回答");
    assert!(ra.unwrap().contains("已经在虚拟 iPhone 上打开") && rb.is_ok());
    let (sa, sb) = (tool(&ta, "app_read", json!({})).await.unwrap(), tool(&tb, "app_read", json!({})).await.unwrap());
    assert!(sa.contains("001的应用") && !sa.contains("v1的应用") && sb.contains("v1的应用"), "{sa}");
    assert_eq!(f.devices(), [("001".into(), true), ("v1".into(), true)]);
    let calls = std::fs::read_to_string(f.tmp.path().join("calls")).unwrap();
    assert_eq!((calls.matches("build-for-testing").count(), calls.matches("simctl create").count()), (1, 1), "代劳程序和底板只准备一次");

    // 输入、过期的编号、坐标
    let typed = tool(&ta, "app_type", json!({"ref": 2, "text": "张三"})).await.unwrap();
    assert!(typed.contains("填好了 输入框“姓名”"), "{typed}");
    assert!(tool(&ta, "app_tap", json!({"ref": 2})).await.unwrap_err().contains("重新读"), "内容变了，旧编号不能用");
    assert!(tool(&ta, "app_tap", json!({"ref": 3})).await.unwrap().contains("点了 按钮“提交”"), "没变的还能点");
    assert!(tool(&ta, "app_type", json!({"ref": 3, "text": "x"})).await.unwrap_err().contains("不是输入框"));
    assert!(tool(&ta, "app_tap", json!({"x": 10, "y": 20.5})).await.is_ok() && tool(&ta, "app_tap", json!({})).await.is_err());
    assert_eq!(tool(&ta, "app_screenshot", json!({})).await.unwrap(), "/9j/x");

    // 人直接点：画面没变不重复传；动过手之后旧编号作废，模型不用等
    let first = f.host.phone_picture(&a, "").await.unwrap().unwrap();
    assert!(f.host.phone_picture(&a, &first.mark).await.unwrap().is_none());
    let touch = |json: serde_json::Value| serde_json::from_value::<Touch>(json).unwrap();
    f.host.touch_phone(&a, &touch(json!({"kind": "type", "clear": 2, "text": "李四"}))).await.unwrap();
    f.host.touch_phone(&a, &touch(json!({"kind": "swipe", "x": 10, "y": 500, "x2": 10, "y2": 100}))).await.unwrap();
    let spot = f.host.phone_pointer(&a).unwrap().expect("滑过就知道滑在哪");
    assert!(spot.n >= 1 && (spot.x, spot.y, spot.to) == (10.0, 500.0, Some((10.0, 100.0))), "{spot:?}");
    let began = Instant::now();
    assert!(tool(&ta, "app_tap", json!({"ref": 3})).await.unwrap_err().contains("提出人刚操作过手机"));
    assert!(began.elapsed() < Duration::from_secs(3), "不停下来等人");
    assert!(tool(&ta, "app_read", json!({})).await.unwrap().contains("值“李四”"));

    // 代劳程序中途没了，下次用时自己起来
    let died = f.host.with_phone(&a, async |h| h.poke("die").await).await;
    assert!(died.unwrap_err().to_string().contains("没有回应"));
    assert!(tool(&ta, "app_read", json!({})).await.unwrap().contains("001的应用"));

    // 满了：都在用就开不了；放手的让出来
    let c = f.mobile("002", COMPILE);
    assert!(f.host.run_app(&c).await.unwrap_err().to_string().contains("都在用"));
    drop(tb);
    *f.host.space("demo-1/v1").watched.lock().unwrap() = None;
    f.host.run_app(&c).await.unwrap();
    assert_eq!(f.devices(), [("001".into(), true), ("002".into(), true), ("v1".into(), false)]);
    drop(ta);
    f.host.sweep_idle(Duration::ZERO).await;
    assert!(f.devices().iter().any(|(n, on)| n == "001" && *on), "有人看着的不关");
    *f.host.space("demo-1/001").watched.lock().unwrap() = None;
    f.host.sweep_idle(Duration::ZERO).await;
    assert!(f.devices().iter().all(|(_, on)| !on), "闲置的关机，设备留着");
    assert_eq!(f.host.phone_state(&a).unwrap(), PhoneState::Off);

    release(f.tmp.path(), &a).await.unwrap();
    assert_eq!(f.devices(), [("002".into(), false), ("v1".into(), false)]);
    release_project(f.tmp.path(), a.parent().unwrap()).await.unwrap();
    assert!(f.devices().is_empty());
    assert_eq!(f.host.phone_state(&b).unwrap(), PhoneState::Unconfirmed { command: COMPILE.into() });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_build_says_why_and_can_be_stopped() {
    let f = Fixture::new();
    let broken = "echo 'main.dart:3 少了分号'; exit 2";
    let dir = f.mobile("001", broken);
    f.host.confirm_mobile_shown(&dir, broken).unwrap();
    let access = f.host.grant(&dir).await.unwrap();
    let e = tool(&access, "app_run", json!({})).await.unwrap_err();
    assert!(e.contains("退出码 2") && e.contains("少了分号"), "{e}");
    assert!(matches!(f.host.phone_state(&dir).unwrap(), PhoneState::Failed { .. }));
    assert!(tool(&access, "app_logs", json!({})).await.unwrap().contains("少了分号"));

    let slow = "echo $$ > pid; sleep 300";
    f.mobile("001", slow);
    f.host.confirm_mobile_shown(&dir, slow).unwrap();
    let (host, at) = (f.host.clone(), dir.clone());
    let running = tokio::spawn(async move { host.run_app(&at).await });
    while !std::fs::read_to_string(dir.join("app/pid")).is_ok_and(|t| t.ends_with('\n')) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(matches!(f.host.phone_state(&dir).unwrap(), PhoneState::Working { .. }));
    f.host.stop_phone(&dir).await.unwrap();
    assert!(running.await.unwrap().unwrap_err().to_string().contains("被停止"));
    assert!(f.devices().iter().all(|(_, on)| !on), "开机到一半的也要关掉：{:?}", f.devices());

    // 上次没清完的：没有记录的删掉，记着但开着的关掉
    std::process::Command::new(f.tmp.path().join("xcrun")).args(["simctl", "create", &format!("{}多余", f.host.phones_prefix()), "t", "r"]).output().unwrap();
    std::process::Command::new(f.tmp.path().join("xcrun")).args(["simctl", "create", "我自己的", "t", "r"]).output().unwrap();
    f.host.tidy_phones().await.unwrap();
    let left: Vec<String> = f.devices().into_iter().map(|(n, _)| n).collect();
    assert!(!left.contains(&"多余".into()) && left.contains(&"我自己的".into()), "{left:?}");
}

/// 示例应用用 swiftc 直接编译，几秒就好；带系统权限弹窗、输入框、开关和长列表。
const SWIFT: &str = r#"import SwiftUI
import UserNotifications
@main struct DemoApp: App { var body: some Scene { WindowGroup { Home() } } }
struct Home: View {
  @State var name = "旧名字"; @State var said = "还没有提交"; @State var on = false
  var body: some View { NavigationStack { List {
    TextField("姓名", text: $name)
    Button("提交") { said = "你好，\(name)" }
    Text(said); Toggle("记住我", isOn: $on)
    Button("要通知权限") { UNUserNotificationCenter.current().requestAuthorization(options: [.alert]) { ok, _ in said = ok ? "给了权限" : "没给权限" } }
    ForEach(0..<40) { Text("第 \($0) 行") }
  }.navigationTitle("NAME") } } }
"#;
const PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>com.example.demo</string><key>CFBundleExecutable</key><string>Demo</string><key>CFBundleName</key><string>Demo</string><key>CFBundlePackageType</key><string>APPL</string><key>CFBundleShortVersionString</key><string>1</string><key>CFBundleVersion</key><string>1</string><key>UILaunchScreen</key><dict/><key>MinimumOSVersion</key><string>17.0</string><key>LSRequiresIPhoneOS</key><true/></dict></plist>"#;
const SWIFTC: &str = "mkdir -p out/Demo.app && cp Info.plist out/Demo.app/ && xcrun -sdk iphonesimulator swiftc -parse-as-library -target arm64-apple-ios17.0-simulator -sdk $(xcrun --sdk iphonesimulator --show-sdk-path) App.swift -o out/Demo.app/Demo && codesign -s - -f out/Demo.app";

/// 提出人不选需求也有自己的一台，装项目主目录里的代码；集成测试另用一台，两边互不影响，他看得到。
#[tokio::test(flavor = "multi_thread")]
async fn a_person_and_the_integration_test_have_their_own_phones() {
    let f = Fixture::new();
    // 主目录不在放工作区的地方
    let made = f.mobile("main", COMPILE);
    let main = f.tmp.path().join("shop");
    std::fs::rename(&made, &main).unwrap();
    let (me, test) = (f.me(), f.mobile("aitest", COMPILE));
    assert_eq!(f.host.phone_state(&me).unwrap(), PhoneState::NotSet);
    f.host.set_source(&me, &main).unwrap();
    f.host.confirm_mobile_shown(&me, COMPILE).unwrap();
    f.host.run_app(&me).await.unwrap();
    assert!(f.host.read_phone(&me).await.unwrap().contains("main的应用"));
    assert!(!me.exists() && f.host.phone_overview(&me).unwrap().others.is_empty());

    // 清单里只有手机端
    f.host.set_sites(&test, &[]).unwrap();
    let access = f.host.grant_for(&test, (false, true)).await.unwrap();
    assert_eq!(access.kind(), "testapp");
    let (_, list) = ask(&access, None, json!({"id": 1, "method": "tools/list"})).await;
    assert!(list["result"]["tools"].as_array().unwrap().iter().all(|t| t["name"].as_str().unwrap().starts_with("app_")));
    let (_, hello) = ask(&access, None, json!({"id": 1, "method": "initialize"})).await;
    let guide = hello["result"]["instructions"].as_str().unwrap().to_string();
    assert!(guide.contains("测试专用的虚拟 iPhone") && !guide.contains("browser_open"), "{guide}");
    assert!(f.host.with_chrome(&test, async |_| Ok(())).await.unwrap_err().to_string().contains("清单里没有网页"), "没有网页时不能变成哪里都能去");
    tool(&access, "app_run", json!({})).await.unwrap();
    assert!(tool(&access, "app_read", json!({})).await.unwrap().contains("aitest的应用"));
    assert!(f.host.read_phone(&me).await.unwrap().contains("main的应用"), "你的那台没被换掉");
    let others = |f: &Fixture| f.host.phone_overview(&f.me()).unwrap().others.into_iter().map(|o| (o.workspace, o.working)).collect::<Vec<_>>();
    assert_eq!(others(&f), [("aitest".into(), true)]);
    drop(access);
    assert_eq!(others(&f), [("aitest".into(), false)], "测完还开着，留着看现场");

    // 清单里有网页也有手机，这一批只用网页就不给手机的
    f.host.set_sites(&test, &["http://localhost:8088".into()]).unwrap();
    let web = f.host.grant_for(&test, (true, false)).await.unwrap();
    let (_, list) = ask(&web, None, json!({"id": 1, "method": "tools/list"})).await;
    assert!(web.kind() == "test" && list["result"]["tools"].as_array().unwrap().iter().all(|t| t["name"].as_str().unwrap().starts_with("browser_")));
    release_project(f.tmp.path(), test.parent().unwrap()).await.unwrap();
    assert!(f.devices().is_empty());
}

/// 真的模拟器：`cargo test -p crewforge-engine --lib real_phone -- --ignored --nocapture`。会建三台虚拟设备，测完删掉。
#[tokio::test(flavor = "multi_thread")]
#[ignore = "要本机有 Xcode 和 iOS 模拟器，约 2 分钟"]
async fn real_phones_run_two_builds_side_by_side() {
    let tmp = tempfile::tempdir().unwrap();
    let host = host_on(tmp.path(), 41000..=41007, "/usr/bin/xcrun".into()).unwrap();
    let f = Fixture { tmp, host };
    let _clean = RemovePhones(f.host.phones_prefix().to_string());
    let mut spaces = Vec::new();
    for name in ["001", "v1"] {
        let dir = f.mobile(name, SWIFTC);
        std::fs::write(dir.join("app/App.swift"), SWIFT.replace("NAME", &format!("{name} 的小店"))).unwrap();
        std::fs::write(dir.join("app/Info.plist"), PLIST).unwrap();
        f.host.confirm_mobile_shown(&dir, SWIFTC).unwrap();
        spaces.push(dir);
    }
    let began = Instant::now();
    let done = tokio::join!(f.host.run_app(&spaces[0]), f.host.run_app(&spaces[1]));
    println!("两台第一次运行 {:?}", began.elapsed());
    let checked = async {
        done.0?;
        done.1?;
        let (ta, tb) = (f.host.grant(&spaces[0]).await?, f.host.grant(&spaces[1]).await?);
        tokio::join!(use_like_a_person(&ta, "001", "v1"), use_like_a_person(&tb, "v1", "001"));
        let again = Instant::now();
        std::fs::write(spaces[0].join("app/App.swift"), SWIFT.replace("NAME", "改过的小店"))?;
        assert!(tool(&ta, "app_run", json!({})).await.unwrap().contains("已经在虚拟 iPhone 上打开"));
        println!("改完再运行 {:?}", again.elapsed());
        assert!(tool(&ta, "app_read", json!({})).await.unwrap().contains("改过的小店"));
        assert!(tool(&ta, "app_logs", json!({})).await.unwrap().contains("状态：正在运行"));
        anyhow::Ok(())
    };
    let outcome = tokio::time::timeout(Duration::from_secs(400), checked).await;
    release_project(f.tmp.path(), spaces[0].parent().unwrap()).await.unwrap();
    outcome.unwrap().unwrap();
}

/// 真的模拟器：提出人的一台和集成测试的一台同时开着，各是各的。
#[tokio::test(flavor = "multi_thread")]
#[ignore = "要本机有 Xcode 和 iOS 模拟器，约 2 分钟"]
async fn real_phones_for_the_person_and_the_integration_test() {
    let tmp = tempfile::tempdir().unwrap();
    let host = host_on(tmp.path(), 41020..=41027, "/usr/bin/xcrun".into()).unwrap();
    let f = Fixture { tmp, host };
    let _clean = RemovePhones(f.host.phones_prefix().to_string());
    let made = f.mobile("main", SWIFTC);
    let (main, me, test) = (f.tmp.path().join("shop"), f.me(), f.mobile("aitest", SWIFTC));
    std::fs::rename(&made, &main).unwrap();
    for (dir, name) in [(&main, "001"), (&test, "v1")] {
        std::fs::write(dir.join("app/App.swift"), SWIFT.replace("NAME", &format!("{name} 的小店"))).unwrap();
        std::fs::write(dir.join("app/Info.plist"), PLIST).unwrap();
    }
    f.host.set_source(&me, &main).unwrap();
    f.host.confirm_mobile_shown(&me, SWIFTC).unwrap();
    f.host.set_sites(&test, &[]).unwrap();
    let checked = async {
        let began = Instant::now();
        f.host.run_app(&me).await?;
        println!("我的一台 {:?}", began.elapsed());
        let access = f.host.grant_for(&test, (false, true)).await?;
        while !tool(&access, "app_run", json!({})).await.map_err(anyhow::Error::msg)?.contains("已经在虚拟 iPhone 上打开") {}
        println!("加上集成测试的 {:?}", began.elapsed());
        use_like_a_person(&access, "v1", "001").await;
        assert!(f.host.read_phone(&me).await?.contains("001 的小店"), "我的没被换掉");
        let seen = f.host.phone_overview(&me)?.others;
        assert!(seen.len() == 1 && seen[0].workspace == "aitest" && seen[0].working);
        assert!(f.host.phone_picture(&test, "").await?.is_some(), "提出人看得到它的画面");
        anyhow::Ok(())
    };
    let outcome = tokio::time::timeout(Duration::from_secs(400), checked).await;
    release_project(f.tmp.path(), test.parent().unwrap()).await.unwrap();
    outcome.unwrap().unwrap();
}

/// 测完把这次建的设备都删掉（包括底板），失败了也删。
struct RemovePhones(String);

impl Drop for RemovePhones {
    fn drop(&mut self) {
        let simctl = |args: &[&str]| std::process::Command::new("xcrun").arg("simctl").args(args).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        for line in simctl(&["list", "devices"]).lines().filter(|l| l.trim_start().starts_with(&self.0)) {
            if let Some(udid) = line.split(['(', ')']).find(|w| uuid::Uuid::parse_str(w).is_ok()) {
                simctl(&["shutdown", udid]);
                simctl(&["delete", udid]);
            }
        }
    }
}

async fn use_like_a_person(access: &Access, mine: &str, other: &str) {
    let t = async |name: &str, args: serde_json::Value| {
        let (began, done) = (Instant::now(), tool(access, name, args.clone()).await);
        if name != "app_read" { println!("{mine} {name} {args} {:?} → {}", began.elapsed(), done.as_deref().unwrap_or_else(|e| e).lines().next().unwrap_or_default().chars().take(80).collect::<String>()); }
        done
    };
    let page = t("app_read", json!({})).await.unwrap();
    println!("{page}\n");
    assert!(page.contains(&format!("{mine} 的小店")) && !page.contains(&format!("{other} 的小店")), "{page}");
    let find = async |what: &str| -> u64 {
        let page = t("app_read", json!({})).await.unwrap();
        let line = page.lines().find(|l| l.starts_with('[') && l.contains(what)).unwrap_or_else(|| panic!("没有 {what}：{page}"));
        line[1..].split(']').next().unwrap().parse().unwrap()
    };
    let shows = async |what: &str| { let page = t("app_read", json!({})).await.unwrap(); assert!(page.contains(what), "要有 {what}：{page}") };
    t("app_type", json!({"ref": find("输入框“姓名”").await, "text": format!("张三{mine}")})).await.unwrap();
    assert!(t("app_tap", json!({"ref": find("第 5 行").await})).await.unwrap_err().contains("键盘盖住"));
    t("app_tap", json!({"ref": find("按钮“提交”").await})).await.unwrap();
    shows(&format!("你好，张三{mine}")).await;
    t("app_scroll", json!({"direction": "down"})).await.unwrap();
    let below = t("app_read", json!({})).await.unwrap();
    assert!(!below.contains("输入框“姓名”"), "{below}");
    assert!(t("app_screenshot", json!({})).await.unwrap().starts_with("/9j/"));
    // 权限弹窗放在后面：刚开机、机器又忙的时候，系统要很久才弹
    t("app_scroll", json!({"direction": "up"})).await.unwrap();
    t("app_scroll", json!({"direction": "up"})).await.unwrap();
    t("app_tap", json!({"ref": find("按钮“要通知权限”").await})).await.unwrap();
    // 机器忙的时候系统要十几秒才弹
    let (began, mut asked) = (Instant::now(), String::new());
    while began.elapsed() < Duration::from_secs(60) && !asked.contains("系统弹出了") {
        asked = t("app_read", json!({})).await.unwrap();
    }
    println!("权限弹窗等了 {:?}", began.elapsed());
    if let (Ok(to), false) = (std::env::var("CREWFORGE_TEST_SHOT"), asked.contains("系统弹出了")) {
        std::fs::write(to, t("app_screenshot", json!({})).await.unwrap()).unwrap();
    }
    assert!(asked.contains("系统弹出了弹窗"), "{asked}");
    let last = asked.lines().rfind(|l| l.contains("按钮“")).unwrap();
    t("app_tap", json!({"ref": last[1..].split(']').next().unwrap().parse::<u64>().unwrap()})).await.unwrap();
    shows("权限").await;
    assert!(t("app_home", json!({})).await.unwrap().contains("系统桌面"));
}

/// 拿真实项目的一份副本从头编译、打开、读一眼，不操作：
/// `CREWFORGE_TEST_MOBILE=<副本目录，里面有 dev-mobile.json> cargo test -p crewforge-engine --lib real_mobile -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "要用 CREWFORGE_TEST_MOBILE 指定项目副本"]
async fn real_mobile_project_builds_and_can_be_read() {
    let dir = PathBuf::from(std::env::var("CREWFORGE_TEST_MOBILE").expect("设置 CREWFORGE_TEST_MOBILE"));
    let tmp = tempfile::tempdir().unwrap();
    let host = host_on(tmp.path(), 41010..=41017, "/usr/bin/xcrun".into()).unwrap();
    let f = Fixture { tmp, host };
    let _clean = RemovePhones(f.host.phones_prefix().to_string());
    f.host.confirm_mobile(&dir, &Mobile::load(&dir).unwrap().unwrap()).unwrap();
    for round in ["从头", "再次"] {
        let began = Instant::now();
        let done = f.host.run_app(&dir).await;
        println!("{round}编译并打开 {:?}：{done:?}\n{}", began.elapsed(), if done.is_err() { f.host.phone_log(&dir, 60).await.unwrap() } else { String::new() });
        done.unwrap();
    }
    tokio::time::sleep(Duration::from_secs(8)).await;
    println!("{}", f.host.read_phone(&dir).await.unwrap());
    println!("=== 日志\n{}", f.host.phone_log(&dir, 15).await.unwrap());
    if let Ok(to) = std::env::var("CREWFORGE_TEST_SHOT") {
        std::fs::write(to, f.host.phone_picture(&dir, "").await.unwrap().unwrap().data).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "要本机有 Chrome for Testing"]
async fn real_chrome_remembers_logins() {
    let f = Fixture::new();
    f.real_chrome();
    let (a, b) = (f.space("001", SERVE, 30), f.space("v1", SERVE, 30));
    let who = "[localStorage.long, sessionStorage.tab, document.cookie].join('|')";
    let look = async |dir: &Path| f.host.with_chrome(dir, async |c| { c.open(&c.home()).await?; c.eval(who).await }).await.unwrap().as_str().unwrap().to_string();
    f.host.start_service(&a).await.unwrap();
    f.host.with_chrome(&a, async |c| { c.open(&c.home()).await?; c.eval("localStorage.long='甲'; sessionStorage.tab='乙'; document.cookie='sid=丙'; document.cookie='keep=丁; max-age=9999'").await }).await.unwrap();

    // 闲置关掉再开：没写有效期的 Cookie 和 sessionStorage 也还在
    f.host.sweep_idle(Duration::ZERO).await;
    f.host.start_service(&a).await.unwrap();
    assert_eq!(look(&a).await, "甲|乙|keep=丁; sid=丙");
    let log = f.host.service_log(&a, 100).unwrap();
    assert!(!log.contains("__crewforge"), "放回登录状态不去请求产品：{log}");

    // 新工作区端口不同，也直接是登录好的
    f.host.start_service(&b).await.unwrap();
    assert_eq!(look(&b).await, "甲|乙|keep=丁; sid=丙");

    // 提出人开这个产品，看到的是同一份；另一个网站的登录不存
    let ua = f.host.start_service(&a).await.unwrap().url;
    f.host.go(&f.me(), &Go::NewTab { url: ua.clone(), private: false }).await.unwrap();
    f.host.with_chrome(&f.me(), async |c| { assert_eq!(c.eval("localStorage.long + document.cookie").await?, "甲keep=丁; sid=丙"); c.new_tab().await?; c.open("data:text/html,x").await }).await.unwrap();

    // 一处退出，处处退出；关掉再开也不会自己又登录上
    for dir in [&a, &b] {
        f.host.with_chrome(dir, async |c| c.eval("localStorage.clear(); sessionStorage.clear(); document.cookie='sid=; max-age=0'").await).await.unwrap();
    }
    f.host.sweep_idle(Duration::ZERO).await;
    f.host.start_service(&b).await.unwrap();
    assert_eq!(look(&b).await, "||keep=丁");
    release_project(f.tmp.path(), a.parent().unwrap()).await.unwrap();
}

/// 集成测试的浏览器：能打开清单里的几个地址，几个账户各登各的，标签页来回切，登录一直留着。
#[tokio::test(flavor = "multi_thread")]
#[ignore = "要本机有 Chrome for Testing"]
async fn real_chrome_tests_a_deployed_product_with_several_sites() {
    let f = Fixture::new();
    f.real_chrome();
    // 借一个工作区的服务当“已经部署好的产品”
    let product = f.space("001", "exec python3 -u -m http.server {port} --bind 0.0.0.0", 30);
    std::fs::write(product.join("index.html"), "<!doctype html><meta charset=utf8><title>产品</title><p id=p></p><script>p.textContent = location.host + ' 登录的是 ' + (localStorage.who ?? '没有人')</script>").unwrap();
    let url = f.host.start_service(&product).await.unwrap().url;
    let port = url.trim_end_matches('/').rsplit(':').next().unwrap().to_string();
    let sites = [format!("http://localhost:{port}"), format!("http://127.0.0.1:{port}"), format!("http://admin.localhost:{port}")];
    let dir = f.tmp.path().join("worktrees/demo-1/aitest");
    f.host.set_sites(&dir, &sites).unwrap();
    let access = f.host.grant_for(&dir, (true, false)).await.unwrap();
    assert_eq!(access.kind(), "test");
    let (_, list) = ask(&access, None, json!({"id": 1, "method": "tools/list"})).await;
    let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"browser_tabs") && names.iter().all(|n| n.starts_with("browser_")), "产品不归它启动：{names:?}");

    let t = async |name: &str, args: serde_json::Value| tool(&access, name, args).await;
    t("browser_open", json!({})).await.unwrap();
    let login = async |who: &str| { f.host.with_chrome(&dir, async |c| c.eval(&format!("localStorage.who='{who}'; location.reload()")).await).await.unwrap(); tokio::time::sleep(Duration::from_millis(500)).await };
    login("A").await;
    assert!(t("browser_tabs", json!({"action": "new", "url": sites[1]})).await.unwrap().contains("新开了 3 号"));
    login("B").await;
    assert!(t("browser_read", json!({})).await.unwrap().contains(&format!("127.0.0.1:{port} 登录的是 B")));
    t("browser_tabs", json!({"action": "switch", "tab": 2})).await.unwrap();
    assert!(t("browser_read", json!({})).await.unwrap().contains(&format!("localhost:{port} 登录的是 A")), "两边各登各的");
    t("browser_open", json!({"url": sites[2]})).await.unwrap();
    assert!(t("browser_open", json!({"url": "http://127.0.0.1:9/"})).await.unwrap_err().contains("只能打开"));
    assert!(t("browser_tabs", json!({"action": "close", "tab": 3})).await.unwrap().contains("关掉了 3 号"));
    assert!(t("browser_tabs", json!({"action": "close", "tab": 2})).await.is_err() && t("browser_tabs", json!({"action": "switch", "tab": 9})).await.is_err());
    drop(access);

    // 应用重开：登录还在，不会当成没人要的数据清掉
    f.host.sweep_idle(Duration::ZERO).await;
    f.host.settle_profiles().unwrap();
    f.host.start_service(&product).await.unwrap();
    f.host.with_chrome(&dir, async |c| c.open(&sites[1]).await).await.unwrap();
    assert!(f.host.with_chrome(&dir, async |c| c.read().await).await.unwrap().contains("登录的是 B"));
    release_project(f.tmp.path(), dir.parent().unwrap()).await.unwrap();
    assert!(!f.profile().exists());
}

/// 无痕标签页看不到共享的登录，同名的共用一份、不同名的不通，弹出的新标签页也在里面；用完再开是全新的。
#[tokio::test(flavor = "multi_thread")]
#[ignore = "要本机有 Chrome for Testing"]
async fn real_chrome_private_tabs_are_separate() {
    let f = Fixture::new();
    f.real_chrome();
    let a = f.space("001", SERVE, 30);
    f.host.start_service(&a).await.unwrap();
    let who = "[localStorage.who ?? '', document.cookie].join('|')";
    let login = |who: &str| format!("localStorage.who='{who}'; document.cookie='sid={who}'");
    let access = f.host.grant(&a).await.unwrap();
    let t = async |name: &str, args: serde_json::Value| tool(&access, name, args).await;
    let run = async |script: &str| f.host.with_chrome(&a, async |c| c.eval(script).await).await.unwrap();
    let new = async |name: &str| t("browser_tabs", json!({"action": "new", "private": name})).await.unwrap();

    t("browser_open", json!({})).await.unwrap();
    run(&login("共享")).await;
    assert!(new("A").await.contains("（无痕 A）"));
    assert_eq!(run(who).await, "|");
    run(&login("甲")).await;
    new("B").await;
    assert_eq!(run(who).await, "|", "两个名字不通");
    run(&login("乙")).await;
    new("A").await;
    assert_eq!(run(who).await, "甲|sid=甲", "同一个名字共用");
    run("void window.open('/')").await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(private_of(&f, &a).await.last().unwrap().as_deref(), Some("A"), "弹出来的也在里面");
    assert_eq!(run(who).await, "甲|sid=甲");
    assert!(t("browser_tabs", json!({"action": "new", "private": "A", "url": "http://127.0.0.1:9/"})).await.unwrap_err().contains("只能打开"), "无痕也只能开自己的产品");
    drop(access);

    assert_eq!(private_of(&f, &a).await, [None]);
    assert_eq!(run(who).await, "共享|sid=共享", "没有动到共享的");
    f.host.with_chrome(&a, async |c| { c.new_private_tab("A").await?; c.open(&c.home()).await }).await.unwrap();
    assert_eq!(run(who).await, "|", "上一轮的不留");

    // 提出人的：关掉最后一个再开就是新的
    let (me, home) = (f.me(), f.host.start_service(&a).await.unwrap().url);
    let mine = async |script: &str| f.host.with_chrome(&me, async |c| c.eval(script).await).await.unwrap();
    f.host.go(&me, &Go::NewTab { url: home.clone(), private: true }).await.unwrap();
    assert_eq!(mine(who).await, "|");
    mine(&login("丙")).await;
    f.host.go(&me, &Go::CloseTab { number: None }).await.unwrap();
    f.host.go(&me, &Go::NewTab { url: home, private: true }).await.unwrap();
    assert_eq!(mine(who).await, "|");
    release_project(f.tmp.path(), a.parent().unwrap()).await.unwrap();
}

/// 移除项目时哪一步没成，登录数据和确认过的命令也不能留下。
#[tokio::test]
async fn removing_a_project_clears_everything_even_when_a_phone_cannot_be_deleted() {
    for (says, fails) in [("Invalid device: x", false), ("CoreSimulator 出错了", true)] {
        let f = Fixture::new();
        let xcrun = f.tmp.path().join("xcrun");
        std::fs::write(&xcrun, format!("#!/bin/sh\necho '{says}' >&2\nexit 148\n")).unwrap();
        std::fs::set_permissions(&xcrun, std::fs::Permissions::from_mode(0o755)).unwrap();
        let dir = f.space("001", SERVE, 30);
        let key = key(&dir).unwrap();
        f.host.records.set_device(&key, "设备").unwrap();
        let profile = f.tmp.path().join(PROFILES).join(project_of(&key));
        std::fs::create_dir_all(profile.join(SHARED)).unwrap();
        assert!(f.host.records.confirmed(project_of(&key)).is_some());
        assert_eq!(release_project(f.tmp.path(), dir.parent().unwrap()).await.is_err(), fails, "{says}");
        assert!(!profile.exists() && f.host.records.confirmed(project_of(&key)).is_none() && f.host.records.device(&key).is_none(), "{says}");
    }
}

#[test]
fn a_port_left_by_another_workspace_is_marked_until_cleaned() {
    let tmp = tempfile::tempdir().unwrap();
    let records = Records::open(tmp.path(), 41100..=41107).unwrap();
    let (port, _) = records.assign("p/001").unwrap();
    assert!(!records.has_stale_port("p/001"), "第一次用的没有东西要清");
    records.forget("p/001").unwrap();
    assert_eq!(records.assign("p/002").unwrap().0, port);
    assert!(records.has_stale_port("p/002"));
    records.cleaned_port("p/002").unwrap();
    assert!(!records.has_stale_port("p/002"));
    records.forget("p/002").unwrap();
    records.assign("q/001").unwrap();
    assert!(!records.has_stale_port("q/001"), "别的项目用的是自己的浏览器");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "要本机有 Chrome for Testing"]
async fn real_chrome_reused_ports_dialogs_and_abandoned_tabs() {
    let f = Fixture::new();
    f.real_chrome();
    let a = f.space("001", SERVE, 30);
    let url = f.host.start_service(&a).await.unwrap().url;
    let eval = async |dir: &Path, script: &str| f.host.with_chrome(dir, async |c| { c.open(&c.home()).await?; c.eval(script).await }).await.unwrap();
    eval(&a, "localStorage.old='旧'").await;
    release(f.tmp.path(), &a).await.unwrap();

    // 下一个工作区分到同一个端口：看不到上一个留下的
    let b = f.space("002", SERVE, 30);
    assert_eq!(f.host.start_service(&b).await.unwrap().url, url);
    assert_eq!(eval(&b, "localStorage.old ?? '没有'").await, "没有");

    // 两个标签页各弹各的框，都处理得了
    f.host.with_chrome(&b, async |c| {
        let first = c.tabs().await.last().unwrap().number;
        c.eval("setTimeout(() => alert('一'), 0)").await?;
        c.new_tab().await?;
        c.open(&c.home()).await?;
        c.eval("setTimeout(() => alert('二'), 0)").await?;
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert_eq!(c.tabs().await.iter().filter(|t| t.dialog).count(), 2);
        assert_eq!(c.answer_dialog(true, None).await?.message, "二");
        c.switch_tab(first)?;
        assert_eq!(c.answer_dialog(true, None).await?.message, "一");
        assert_eq!(c.eval("1+1").await?, 2);
        Ok(())
    }).await.unwrap();

    // 开标签页时被停下：不留下没人管的
    let count = async || f.host.with_chrome(&b, async |c| Ok(c.whole("Target.getTargets", json!({})).await?["targetInfos"].as_array().unwrap().iter().filter(|t| t["type"] == "page").count())).await.unwrap();
    let before = count().await;
    let c = f.space("003", SERVE, 30);
    f.host.start_service(&c).await.unwrap();
    for ms in [1, 5, 20, 60] {
        let _ = tokio::time::timeout(Duration::from_millis(ms), f.host.with_chrome(&c, async |_| { std::future::pending::<()>().await; Ok(()) })).await;
    }
    release(f.tmp.path(), &c).await.unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(count().await, before);
    release_project(f.tmp.path(), b.parent().unwrap()).await.unwrap();
}
