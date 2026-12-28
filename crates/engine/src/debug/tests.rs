//! 产品服务用 python 起真的网页服务；浏览器用按同样协议回话的假程序，真的 Chrome 由最后一个测试手工跑。

use super::*;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

const SERVE: &str = "exec python3 -u -m http.server {port} --bind 127.0.0.1";

struct Fixture {
    tmp: tempfile::TempDir,
    host: Arc<Host>,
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
        self.host.confirm(&dir, command).unwrap();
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
    assert!(f.host.service_log(&a, 100).await.unwrap().contains("GET / HTTP"));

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
    f.host.confirm(&dir, SERVE).unwrap();
    assert!(f.host.start_service(&dir).await.is_err(), "确认的是另一条");
    assert!(!dir.join("ran").exists());
    std::fs::remove_file(dir.join(FILE)).unwrap();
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
