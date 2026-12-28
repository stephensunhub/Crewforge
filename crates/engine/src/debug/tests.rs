//! 产品服务用 python 起真的网页服务；浏览器用按同样协议回话的假程序，真的 Chrome 由最后一个测试手工跑。

use super::*;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

const SERVE: &str = "exec python3 -u -m http.server {port} --bind 127.0.0.1";

struct Fixture {
    tmp: tempfile::TempDir,
    host: Arc<Host>,
}

/// 测试失败时也不留下进程：丢掉服务和浏览器就会结束它们。
impl Drop for Fixture {
    fn drop(&mut self) {
        self.host.spaces.lock().unwrap().clear();
    }
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        // 每个测试一段端口：各有各的记录，一起跑时会抢同一个号
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let first = 20000 + (std::process::id() % 100) as u16 * 200 + NEXT.fetch_add(1, Ordering::SeqCst) as u16 * 8;
        let host = host_on(tmp.path(), first..=first + 7).unwrap();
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

    fn profile(&self, name: &str) -> PathBuf {
        self.tmp.path().join(PROFILES).join("demo-1").join(name)
    }
}

/// 从 3 读、往 4 写的假浏览器。
const FAKE_CHROME: &str = r#"#!/usr/bin/env python3
import json, os
buf = b""
def say(m): os.write(4, json.dumps(m).encode() + b"\0")
while True:
    got = os.read(3, 65536)
    if not got: break
    buf += got
    while b"\0" in buf:
        one, buf = buf.split(b"\0", 1)
        m = json.loads(one)
        result = {}
        if m["method"] == "Target.setAutoAttach":
            say({"method": "Target.attachedToTarget", "params": {"sessionId": "s1", "targetInfo": {"type": "page", "targetId": "t1"}}})
        if m["method"] == "Page.navigate":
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
    let away = "python3 -c \"import os,subprocess;p=subprocess.Popen(['python3','-m','http.server',os.environ['PORT'],'--bind','127.0.0.1'],start_new_session=True);open('pid','w').write(str(p.pid))\"; sleep 60";
    let dir = f.space("001", away, 20);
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
    let dir = f.space("001", "python3 -m http.server {port} --bind 127.0.0.1 & echo $! > pid; wait; exit 7", 30);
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

#[tokio::test(flavor = "multi_thread")]
async fn the_browser_is_kept_reopened_after_a_crash_and_cleaned_up() {
    let f = Fixture::new();
    let dir = f.space("001", SERVE, 30);
    assert!(f.host.with_chrome(&dir, async |_| Ok(())).await.unwrap_err().to_string().contains("还没有启动"));
    let url = f.host.start_service(&dir).await.unwrap().url;
    assert!(f.host.with_chrome(&dir, async |_| Ok(())).await.unwrap_err().to_string().contains("Chrome for Testing"), "没装时说明放哪");
    f.install(FAKE_CHROME);

    let first = pid_of(&f, &dir).await;
    assert_eq!(pid_of(&f, &dir).await, first, "同一个工作区接着用");
    assert!(f.profile("001").is_dir());
    f.host.with_chrome(&dir, async |c| c.open(&format!("{url}a")).await).await.unwrap();
    let e = f.host.with_chrome(&dir, async |c| c.open("http://127.0.0.1:1/").await).await.unwrap_err().to_string();
    assert!(e.contains("只能打开本工作区的地址"), "{e}");

    let e = f.host.with_chrome(&dir, async |c| c.send("Test.die", json!({})).await).await.unwrap_err().to_string();
    assert!(e.contains("已经关闭"), "崩溃时马上报出来，不等超时：{e}");
    let second = pid_of(&f, &dir).await;
    assert_ne!(second, first);

    // 工作区结束：进程、数据、端口都清掉
    release(f.tmp.path(), &dir).await.unwrap();
    assert!(!alive(second) && !f.profile("001").exists() && f.host.records.port("demo-1/001").is_none());
    release(f.tmp.path(), &dir).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn at_most_three_browsers_and_idle_ones_make_room() {
    let f = Fixture::new();
    f.install(FAKE_CHROME);
    let mut dirs = Vec::new();
    for name in ["001", "002", "003", "004"] {
        let dir = f.space(name, SERVE, 30);
        f.host.start_service(&dir).await.unwrap();
        dirs.push(dir);
    }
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
    assert!(alive(pids[1]) && matches!(f.host.service_state(&dirs[1]).await.unwrap(), ServiceState::Running { .. }));
    drop(holds);
    f.host.sweep_idle(Duration::from_secs(600)).await;
    assert!(alive(pids[1]), "刚放手的还不算闲置");
    f.host.sweep_idle(Duration::ZERO).await;
    assert!(!alive(pids[1]) && !alive(pids[2]) && f.profile("002").is_dir());
    assert_eq!(f.host.service_state(&dirs[1]).await.unwrap(), ServiceState::Stopped);
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_project_clears_all_its_workspaces_and_its_confirmation() {
    let f = Fixture::new();
    f.install(FAKE_CHROME);
    let dir = f.space("001", SERVE, 30);
    f.host.start_service(&dir).await.unwrap();
    let pid = pid_of(&f, &dir).await;
    release_project(f.tmp.path(), dir.parent().unwrap()).await.unwrap();
    assert!(!alive(pid) && !f.profile("001").exists());
    assert_eq!(f.host.service_state(&dir).await.unwrap(), ServiceState::Unconfirmed { command: SERVE.into() });
}

#[test]
fn profiles_left_from_an_unfinished_cleanup_are_removed_at_start() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("debug.json"), r#"{"ports":{"demo-1/001":42500}}"#).unwrap();
    for name in ["001", "002"] {
        std::fs::create_dir_all(tmp.path().join(PROFILES).join("demo-1").join(name)).unwrap();
    }
    host(tmp.path()).unwrap();
    let left = |name: &str| tmp.path().join(PROFILES).join("demo-1").join(name).exists();
    assert!(left("001") && !left("002"));
}

/// 真的 Chrome：`CREWFORGE_TEST_CHROME=<chrome-mac-arm64 所在的目录> cargo test -p crewforge-engine real_chrome -- --ignored`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "要本机有 Chrome for Testing"]
async fn real_chrome_stays_inside_its_workspace_and_remembers_the_login() {
    let from = std::env::var("CREWFORGE_TEST_CHROME").expect("设置 CREWFORGE_TEST_CHROME");
    let f = Fixture::new();
    std::fs::create_dir_all(f.tmp.path().join("tools")).unwrap();
    std::os::unix::fs::symlink(&from, f.tmp.path().join("tools/chrome-for-testing")).unwrap();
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
    assert!(!f.profile("001").exists() && !f.profile("v1").exists());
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
    assert!(f.host.is_ready(&a).await.unwrap() && !f.host.is_ready(&bare).await.unwrap(), "没确认过的不给工具");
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
    let from = std::env::var("CREWFORGE_TEST_CHROME").expect("设置 CREWFORGE_TEST_CHROME");
    let f = Fixture::new();
    std::fs::create_dir_all(f.tmp.path().join("tools")).unwrap();
    std::os::unix::fs::symlink(&from, f.tmp.path().join("tools/chrome-for-testing")).unwrap();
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

    let covered = click("被挡住的").await.unwrap_err();
    assert!(covered.contains("盖着") && covered.contains("横幅"), "{covered}");
    click("框里的按钮").await.unwrap();
    shows("框里点到了").await;

    let old = find("按钮“删除”").await;
    assert!(click("新窗口").await.unwrap().contains("2 个标签页"));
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
async fn the_model_waits_while_a_person_is_operating() {
    let f = Fixture::new();
    f.install(FAKE_CHROME);
    let dir = f.space("001", SERVE, 30);
    assert!(f.host.overview(&dir).await.unwrap().page.is_none());
    f.host.start_service(&dir).await.unwrap();
    assert!(f.host.input(&dir, &[]).await.is_err(), "浏览器没开时说明原因");
    pid_of(&f, &dir).await;
    let access = f.host.grant(&dir).await.unwrap();

    // 只是移动鼠标不算接手
    f.host.input(&dir, &click_at(1.0, 1.0)[..1]).await.unwrap();
    assert!(!f.host.overview(&dir).await.unwrap().person);
    f.host.input(&dir, &click_at(1.0, 1.0)).await.unwrap();
    assert!(f.host.overview(&dir).await.unwrap().person);
    assert!(f.host.wait_for_person(&dir, Duration::ZERO).await.unwrap_err().to_string().contains("提出人正在操作"));
    let began = Instant::now();
    tool(&access, "browser_problems", json!({})).await.unwrap();
    assert!(began.elapsed() > Duration::from_secs(2), "等人停手才接着操作");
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
async fn real_chrome_shows_pictures_and_takes_a_persons_input() {
    let from = std::env::var("CREWFORGE_TEST_CHROME").expect("设置 CREWFORGE_TEST_CHROME");
    let f = Fixture::new();
    std::fs::create_dir_all(f.tmp.path().join("tools")).unwrap();
    std::os::unix::fs::symlink(&from, f.tmp.path().join("tools/chrome-for-testing")).unwrap();
    let dir = f.space("001", SERVE, 30);
    std::fs::write(dir.join("index.html"), "<!doctype html><meta charset=utf8><title>首页</title><style>*{margin:0}</style><input id=i style='position:absolute;left:0;top:0;width:200px;height:40px'><button style='position:absolute;left:0;top:100px;width:200px;height:40px' onclick=\"document.body.style.background='red';document.title=i.value\">变红</button><a href=two.html style='position:absolute;left:0;top:200px;width:200px;height:40px;display:block'>第二页</a>").unwrap();
    std::fs::write(dir.join("two.html"), "<!doctype html><meta charset=utf8><title>第二页</title>二").unwrap();
    f.host.start_service(&dir).await.unwrap();
    f.host.show_browser(&dir).await.unwrap();
    let page = async || f.host.overview(&dir).await.unwrap().page.unwrap();
    assert_eq!(page().await.title, "首页");

    let (first, data) = f.host.frame(&dir, 0).await.unwrap().expect("刚开始看就要有画面");
    assert!(data.starts_with("/9j/"));
    // 可能还有一两帧没画完的，之后没有变化就没有新画面
    let mut last = first;
    while let Some((n, _)) = f.host.frame(&dir, last).await.unwrap() { last = n; }
    f.host.input(&dir, &click_at(100.0, 20.0)).await.unwrap();
    let typed = json!([{"kind": "compose", "text": "ni"}, {"kind": "compose", "text": "ni hao"}, {"kind": "insert", "text": "你好"},
        {"kind": "key", "down": true, "key": "a", "code": "KeyA", "virtual_key": 65, "modifiers": 0, "text": "a"}, {"kind": "key", "down": false, "key": "a", "code": "KeyA", "virtual_key": 65, "modifiers": 0, "text": ""}]);
    f.host.input(&dir, &serde_json::from_value::<Vec<Input>>(typed).unwrap()).await.unwrap();
    let all = json!([{"kind": "key", "down": true, "key": "a", "code": "KeyA", "virtual_key": 65, "modifiers": 4, "text": ""}]);
    f.host.input(&dir, &serde_json::from_value::<Vec<Input>>(all).unwrap()).await.unwrap();
    assert_eq!(f.host.copy(&dir, false).await.unwrap(), "你好a", "中文、普通按键、全选、复制");
    let began = Instant::now();
    f.host.input(&dir, &click_at(100.0, 120.0)).await.unwrap();
    let (next, _) = f.host.frame(&dir, last).await.unwrap().expect("点了要有新画面");
    println!("点击到新画面 {:?}", began.elapsed());
    assert!(next > last);
    assert_eq!(page().await.title, "你好a");
    let (again, _) = f.host.frame(&dir, 0).await.unwrap().expect("重新打开这一页，没有变化也要马上有画面");
    assert!(again > next);

    // 页面一直在动时画面要流畅，而且真的在动
    f.host.with_chrome(&dir, async |c| c.eval("(() => { const d = document.createElement('div'); d.id = 'm'; d.style = 'position:fixed;top:400px;width:80px;height:80px;background:blue'; document.body.append(d); d.animate([{ left: '0px' }, { left: '900px' }], { duration: 3000, iterations: Infinity }); })()").await).await.unwrap();
    let (began, mut count, mut pictures) = (Instant::now(), 0, std::collections::HashSet::new());
    while began.elapsed() < Duration::from_secs(1) {
        if let Some((n, data)) = f.host.frame(&dir, last.max(again)).await.unwrap() { last = n; count += 1; pictures.insert(data); }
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
    assert!(f.host.go(&dir, &Go::Open { url: "http://127.0.0.1:9/".into() }).await.is_err() && f.host.go(&dir, &Go::CloseTab).await.is_err());
    f.host.go(&dir, &Go::Reload).await.unwrap();
    settled("第二页").await;
    release(f.tmp.path(), &dir).await.unwrap();
}
