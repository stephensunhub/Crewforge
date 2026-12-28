//! 一个工作区的产品服务：启动、等它能打开、留日志、整组停止。
//! 没有沙箱，和 [`crate::command`] 一样，调用方要先得到人的同意。

use super::config::Manifest;
use crate::{command, proc_registry};
use anyhow::{Context, Result, bail};
use std::collections::VecDeque;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::watch;

const LOG_LINES: usize = 500;
/// 出错时交出去的日志行数
const TAIL: usize = 40;
/// 请它退出后等多久再强制结束
const GRACE: Duration = Duration::from_secs(3);

type Logs = Arc<Mutex<VecDeque<String>>>;

/// 给人和模型看的那一面：随时能看，不用等正在做的操作。
#[derive(Clone)]
pub(super) struct Shown {
    pub url: String,
    logs: Logs,
    exited: watch::Receiver<Option<String>>,
}

impl Shown {
    /// 已经退出时返回说明。
    pub fn exit(&self) -> Option<String> {
        self.exited.borrow().clone()
    }

    pub fn log_tail(&self, lines: usize) -> String {
        let logs = self.logs.lock().unwrap();
        logs.iter().skip(logs.len().saturating_sub(lines)).cloned().collect::<Vec<_>>().join("\n")
    }
}

pub(super) struct Service {
    group: i32,
    /// `exited` 退出后是说明，还在运行是 None
    pub shown: Shown,
    /// 一直开着：Vite 等开发服务发现标准输入关了会自己退出
    _stdin: tokio::process::ChildStdin,
}

impl Service {
    /// 只是运行起来，能不能打开由 [`Service::ready`] 等。
    pub fn spawn(dir: &Path, manifest: &Manifest, port: u16) -> Result<Self> {
        let [program, flag, script] = command::shell(&manifest.command_on(port));
        let mut cmd = tokio::process::Command::new(program);
        cmd.args([flag, script])
            .current_dir(dir)
            // BROWSER=none：不让开发服务自己打开用户的浏览器
            .envs([("PORT", port.to_string().as_str()), ("BROWSER", "none"), ("NO_COLOR", "1"), ("GIT_TERMINAL_PROMPT", "0")])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        let mut child = cmd.spawn().context("无法启动产品服务")?;
        let group = child.id().context("产品服务一启动就结束了")? as i32;
        let Some(registered) = proc_registry::register_started(group as u32) else { bail!("应用正在退出") };
        let logs = Logs::default();
        let stdin = child.stdin.take().context("连不上产品服务的标准输入")?;
        collect(child.stdout.take().context("读不到产品服务的输出")?, logs.clone());
        collect(child.stderr.take().context("读不到产品服务的错误输出")?, logs.clone());
        let (tell, exited) = watch::channel(None);
        tokio::spawn(async move {
            let how = match child.wait().await {
                Ok(status) => status.code().map_or("被终止了".into(), |code| format!("退出了（退出码 {code}）")),
                Err(e) => format!("状态读不到了：{e}"),
            };
            // 它起的别的进程也一起收掉，再说已经退出。之后这个编号可能归别的程序，不能再按它去结束
            proc_registry::stop_group(group, GRACE).await;
            drop(registered);
            tell.send_replace(Some(how));
        });
        Ok(Self { group, shown: Shown { url: manifest.url_on(port), logs, exited }, _stdin: stdin })
    }

    /// 等到能打开。没成功时把它起的进程都结束掉，错误里带日志末尾。
    pub async fn ready(&mut self, port: u16, limit: Duration) -> Result<()> {
        if let Err(e) = self.wait(port, limit).await {
            self.stop().await;
            let tail = self.shown.log_tail(TAIL);
            bail!("{e:#}{}", if tail.is_empty() { "，没有任何输出".into() } else { format!("。日志末尾：\n{tail}") });
        }
        Ok(())
    }

    async fn wait(&self, port: u16, limit: Duration) -> Result<()> {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(how) = self.shown.exit() {
                bail!("产品服务{how}");
            }
            let last = match status(&self.shown.url, port).await {
                Ok(code) if code < 500 => break,
                Ok(code) => format!("返回 {code}"),
                // 还没开始监听，接着等
                Err(_) => "连不上".into(),
            };
            if Instant::now() >= deadline {
                bail!("等了 {} 秒，{} 还是{last}", limit.as_secs(), self.shown.url);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        // 打得开还不够：要确认是我们刚启动的这一组在监听，不然可能测到别的工作区
        let listeners = listeners(port).await?;
        if listeners.is_empty() {
            bail!("{} 打得开，但查不出是哪个程序在监听", self.shown.url);
        }
        if let Some(other) = listeners.iter().find(|pid| unsafe { libc::getpgid(**pid) } != self.group) {
            bail!("端口 {port} 上监听的进程 {other} 不是这次启动的那一组：命令把服务放到了后台，或端口被别的程序抢了。启动命令要一直在前台运行");
        }
        Ok(())
    }

    /// 先请整组退出，过一会还在的强制结束。
    pub async fn stop(&mut self) {
        if self.shown.exit().is_none() {
            proc_registry::stop_group(self.group, GRACE).await;
            // 发送的一方没了也算退出
            let _ = self.shown.exited.wait_for(|how| how.is_some()).await;
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if self.shown.exit().is_none() {
            proc_registry::kill_now(self.group);
        }
    }
}

fn collect(from: impl AsyncRead + Unpin + Send + 'static, logs: Logs) {
    tokio::spawn(async move {
        let mut reader = BufReader::new(from);
        let mut line = Vec::new();
        // 读到结束或读不了就停；服务退出由另一处报告
        while matches!(reader.read_until(b'\n', &mut line).await, Ok(n) if n > 0) {
            let mut logs = logs.lock().unwrap();
            logs.push_back(String::from_utf8_lossy(&line).trim_end().to_string());
            if logs.len() > LOG_LINES {
                logs.pop_front();
            }
            line.clear();
        }
    });
}

/// 请求一次，返回状态码。
async fn status(url: &str, port: u16) -> Result<u16> {
    let rest = url.strip_prefix("http://").unwrap_or(url);
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    // 子域名系统不一定解析得了，都是本机
    let host = if authority.starts_with("127.0.0.1") { "127.0.0.1" } else { "localhost" };
    let ask = async {
        let mut stream = tokio::net::TcpStream::connect((host, port)).await?;
        stream.write_all(format!("GET /{path} HTTP/1.1\r\nHost: {authority}\r\nAccept: text/html\r\nConnection: close\r\n\r\n").as_bytes()).await?;
        let mut head = [0u8; 12];
        stream.read_exact(&mut head).await?;
        anyhow::Ok(String::from_utf8_lossy(&head).split(' ').nth(1).and_then(|code| code.parse().ok()).context("不是 HTTP 回应")?)
    };
    tokio::time::timeout(Duration::from_secs(10), ask).await.context("没有回应")?
}

/// 正在监听这个端口的进程。
async fn listeners(port: u16) -> Result<Vec<i32>> {
    let out = tokio::process::Command::new("/usr/sbin/lsof")
        .args(["-nP", "-t", "-sTCP:LISTEN", &format!("-iTCP:{port}")])
        .output()
        .await
        .context("无法运行 lsof")?;
    Ok(String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.trim().parse().ok()).collect())
}
