//! 应用里的终端：在项目目录或需求工作区里开一个登录 shell。
//! 这是用户自己的终端，里面做的事不经过角色核对；合并前的检查仍然生效。
//! 接管角色会话的终端会占住对应的需求或对话：占用期间系统不再派角色去改同一个工作区。

use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::Serialize;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};

struct Open {
    master: Box<dyn MasterPty + Send>,
    /// 要写进去的内容，由这个终端自己的线程写
    input: std::sync::mpsc::Sender<Vec<u8>>,
    killer: Box<dyn portable_pty::ChildKiller + Send + Sync>,
    pid: Option<u32>,
    /// 接管时占住的 (项目, 需求或对话)；终端关闭或退出就释放
    hold: Option<(String, String)>,
}

#[derive(Default, Clone)]
pub struct Terminals(Arc<Mutex<HashMap<String, Open>>>);

#[derive(Clone, Serialize)]
struct Output {
    id: String,
    /// 原始字节：按字节传，避免把一个汉字从中间切开
    bytes: Vec<u8>,
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize { cols: cols.max(20), rows: rows.max(5), pixel_width: 0, pixel_height: 0 }
}

impl Terminals {
    pub fn open(&self, handle: AppHandle, dir: &Path, cols: u16, rows: u16, hold: Option<(String, String)>) -> Result<String, String> {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
        let on_exit = handle.clone();
        self.spawn(
            &shell,
            dir,
            cols,
            rows,
            hold,
            // 窗口关着时发不出去也没关系
            move |id, bytes| drop(handle.emit("term://data", Output { id: id.to_string(), bytes: bytes.to_vec() })),
            move |id| drop(on_exit.emit("term://exit", id)),
        )
    }

    fn spawn(
        &self,
        shell: &str,
        dir: &Path,
        cols: u16,
        rows: u16,
        hold: Option<(String, String)>,
        on_data: impl Fn(&str, &[u8]) + Send + 'static,
        on_exit: impl FnOnce(&str) + Send + 'static,
    ) -> Result<String, String> {
        let pair = native_pty_system().openpty(size(cols, rows)).map_err(|e| format!("无法打开终端：{e}"))?;
        let mut command = CommandBuilder::new(shell);
        command.arg("-l");
        command.cwd(dir);
        command.env("TERM", "xterm-256color");
        if std::env::var_os("LANG").is_none() {
            command.env("LANG", "zh_CN.UTF-8");
        }
        let mut child = pair.slave.spawn_command(command).map_err(|e| format!("无法启动 {shell}：{e}"))?;
        // 从端交给子进程后要关掉，否则它退出时读端收不到结束
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let mut writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        // 前台的命令不读输入时，写会一直等着。放在自己的线程里等，不能占着大家共用的锁：否则别的终端、关闭、整个应用都跟着卡住
        let (input, waiting) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            for data in waiting {
                if writer.write_all(&data).and_then(|_| writer.flush()).is_err() {
                    // 终端已经结束
                    return;
                }
            }
        });
        let id = uuid::Uuid::new_v4().to_string();
        self.0.lock().unwrap().insert(id.clone(), Open { master: pair.master, input, killer: child.clone_killer(), pid: child.process_id(), hold });
        let (all, key) = (self.clone(), id.clone());
        std::thread::spawn(move || {
            let mut buffer = [0u8; 8192];
            while let Ok(n) = reader.read(&mut buffer) {
                if n == 0 {
                    break;
                }
                on_data(&key, &buffer[..n]);
            }
            let _ = child.wait();
            all.0.lock().unwrap().remove(&key);
            on_exit(&key);
        });
        Ok(id)
    }

    /// 有没有终端占着这个需求或对话。
    pub fn holds(&self, project_id: &str, thread: &str) -> bool {
        self.0.lock().unwrap().values().any(|o| o.hold.as_ref().is_some_and(|(p, t)| p == project_id && t == thread))
    }

    /// 这个项目有终端在接管某个会话。
    pub fn holds_project(&self, project_id: &str) -> bool {
        self.0.lock().unwrap().values().any(|o| o.hold.as_ref().is_some_and(|(p, _)| p == project_id))
    }

    pub fn write(&self, id: &str, data: &str) -> Result<(), String> {
        let all = self.0.lock().unwrap();
        let open = all.get(id).ok_or("终端已经关闭")?;
        open.input.send(data.as_bytes().to_vec()).map_err(|_| "终端已经关闭".to_string())
    }

    pub fn resize(&self, id: &str, cols: u16, rows: u16) -> Result<(), String> {
        let all = self.0.lock().unwrap();
        let open = all.get(id).ok_or("终端已经关闭")?;
        open.master.resize(size(cols, rows)).map_err(|e| e.to_string())
    }

    pub fn close(&self, id: &str) {
        if let Some(open) = self.0.lock().unwrap().remove(id) {
            kill(open);
        }
    }

    /// 应用退出时全部结束，不留下后台进程。
    pub fn close_all(&self) {
        for (_, open) in self.0.lock().unwrap().drain() {
            kill(open);
        }
    }
}

fn kill(mut open: Open) {
    // shell 里起的命令在同一个会话里，先给整个进程组发挂断
    #[cfg(unix)]
    if let Some(pid) = open.pid {
        unsafe { libc::killpg(pid as i32, libc::SIGHUP) };
    }
    let _ = open.killer.kill();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    #[test]
    fn a_shell_runs_in_the_given_directory_and_ends_when_closed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("标记.txt"), "").unwrap();
        let terminals = Terminals::default();
        let (data, received) = mpsc::channel::<Vec<u8>>();
        let (done, exited) = mpsc::channel::<()>();
        let id = terminals
            .spawn("/bin/sh", dir.path(), 80, 24, None, move |_, b| drop(data.send(b.to_vec())), move |_| { let _ = done.send(()); })
            .unwrap();
        terminals.resize(&id, 100, 30).unwrap();
        terminals.write(&id, "ls; echo $((6*7))个; sleep 60\n").unwrap();
        let mut seen = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline && !String::from_utf8_lossy(&seen).contains("42个") {
            if let Ok(bytes) = received.recv_timeout(Duration::from_millis(200)) {
                seen.extend(bytes);
            }
        }
        let text = String::from_utf8_lossy(&seen);
        assert!(text.contains("42个") && text.contains("标记.txt"), "{text}");

        terminals.close_all();
        exited.recv_timeout(Duration::from_secs(15)).expect("关闭后 shell 和它起的命令要结束");
        assert!(terminals.write(&id, "x").is_err());
    }

    #[test]
    fn pasting_while_nothing_reads_does_not_block_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let terminals = Terminals::default();
        let (done, exited) = mpsc::channel::<()>();
        let id = terminals.spawn("/bin/sh", dir.path(), 80, 24, None, |_, _| {}, move |_| { let _ = done.send(()); }).unwrap();
        terminals.write(&id, "sleep 60\n").unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let (tell, finished) = mpsc::channel::<()>();
        let (all, key) = (terminals.clone(), id.clone());
        std::thread::spawn(move || {
            all.write(&key, &"一行粘贴进来的文字\n".repeat(2000)).unwrap();
            assert!(!all.holds("p", "001"));
            all.close(&key);
            let _ = tell.send(());
        });
        finished.recv_timeout(Duration::from_secs(10)).expect("写不进去时也要马上返回，还能关掉终端");
        exited.recv_timeout(Duration::from_secs(15)).unwrap();
    }

    #[test]
    fn a_takeover_holds_its_thread_until_the_terminal_closes() {
        let dir = tempfile::tempdir().unwrap();
        let terminals = Terminals::default();
        let (done, exited) = std::sync::mpsc::channel::<()>();
        let id = terminals.spawn("/bin/sh", dir.path(), 80, 24, Some(("p".into(), "001".into())), |_, _| {}, move |_| { let _ = done.send(()); }).unwrap();
        assert!(terminals.holds("p", "001"));
        assert!(!terminals.holds("p", "002") && !terminals.holds("q", "001"), "只占住接管的那一个");
        terminals.close(&id);
        assert!(!terminals.holds("p", "001"), "关闭后立刻释放");
        exited.recv_timeout(std::time::Duration::from_secs(15)).unwrap();
    }
}
