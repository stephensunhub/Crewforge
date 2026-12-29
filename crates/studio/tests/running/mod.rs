//! 在一个工作区里真的起一个产品服务，用来看需求、对话、项目结束时有没有收掉。

use crewforge_engine::{debug, workspace::WorkspaceManager};
use std::path::{Path, PathBuf};

pub struct Running {
    port: u16,
    profile: PathBuf,
}

/// `port` 各测试写不同的：测试同时跑，各有各的记录，自动分配会抢同一个。调试环境已经打开过的用不上它，以实际的为准。
pub async fn start(root: &Path, repo: &Path, name: &str, port: u16) -> Running {
    let worktree = WorkspaceManager::new(root).worktree_path(repo, name);
    let project = worktree.parent().unwrap().file_name().unwrap().to_str().unwrap().to_string();
    let records = serde_json::json!({"ports": {format!("{project}/{name}"): port}});
    std::fs::write(root.join("debug.json"), records.to_string()).unwrap();
    std::fs::create_dir_all(&worktree).unwrap();
    // 不用 `-m http.server`：它开始监听前要反查本机域名，GitHub 的 Mac 上要三十多秒
    let command = "exec python3 -c \"import http.server as h, socketserver as s; s.TCPServer.allow_reuse_address = True; s.ThreadingTCPServer(('127.0.0.1', {port}), h.SimpleHTTPRequestHandler).serve_forever()\"";
    std::fs::write(worktree.join(debug::FILE), serde_json::json!({"command": command, "url": "http://127.0.0.1:{port}/"}).to_string()).unwrap();
    let host = debug::host(root).unwrap();
    host.confirm_shown(&worktree, command).unwrap();
    let url = host.start_service(&worktree).await.unwrap().url;
    let port = url.trim_end_matches('/').rsplit(':').next().unwrap().parse().unwrap();
    let profile = root.join("browser").join(project).join("shared");
    std::fs::create_dir_all(&profile).unwrap();
    let running = Running { port, profile };
    assert!(running.listening());
    running
}

impl Running {
    fn listening(&self) -> bool {
        std::net::TcpStream::connect(("127.0.0.1", self.port)).is_ok()
    }

    /// 需求或对话结束：自己的产品服务停掉，项目共用的浏览器数据（登录）留着。
    #[allow(dead_code)]
    pub fn assert_stopped(&self) {
        assert!(!self.listening(), "产品服务要停掉");
        assert!(self.profile.exists(), "登录是项目共用的，不能跟着一个需求删掉");
    }

    /// 移除项目：浏览器数据也删掉。
    #[allow(dead_code)]
    pub fn assert_cleared(&self) {
        assert!(!self.listening(), "产品服务要停掉");
        assert!(!self.profile.exists(), "浏览器数据要删掉");
    }
}
