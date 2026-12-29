//! 运行一条项目自己的命令（安装、构建、测试），拿到完整输出。
//!
//! 命令放在独立的进程组里：超时、被停下（future 被丢弃）或跑完时整组结束，不留下它起的后台进程；
//! 应用退出时由进程登记统一终止。没有沙箱，调用方要先得到人的同意。

use crate::proc_registry;
use anyhow::{Context, Result, bail};
use std::path::Path;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};

pub struct Output {
    /// None：超时，已终止
    pub code: Option<i32>,
    pub timed_out: bool,
    /// 标准输出和错误输出按出现的先后排，一行不会拆开：最后几行就是命令结束前说的话
    pub text: String,
}

/// 命令结束后，最多再等多久读完它留下的输出
const LEFTOVER: Duration = Duration::from_secs(5);

struct Group(u32);

impl Drop for Group {
    fn drop(&mut self) {
        #[cfg(unix)]
        unsafe {
            libc::killpg(self.0 as i32, libc::SIGKILL);
        }
    }
}

/// 接上一整行。上一段没有换行就结束了的，先补一个，免得两行连在一起。
fn append(text: &Mutex<Vec<u8>>, line: &[u8]) {
    let mut text = text.lock().unwrap_or_else(|e| e.into_inner());
    if text.last().is_some_and(|b| !matches!(b, b'\n' | b'\r')) {
        text.push(b'\n');
    }
    text.extend_from_slice(line);
}

/// 读到结束；期间每凑够一行就原样接到 `text` 后面，并交出去。只用回车刷新同一行的进度也算一行。
async fn read_lines(mut from: impl AsyncRead + Unpin, text: &Mutex<Vec<u8>>, on_line: &(dyn Fn(&str) + Sync)) -> std::io::Result<()> {
    let (mut all, mut start) = (Vec::new(), 0);
    let mut chunk = [0u8; 8192];
    loop {
        let n = from.read(&mut chunk).await?;
        let scanned = all.len();
        all.extend_from_slice(&chunk[..n]);
        for i in scanned..all.len() {
            if matches!(all[i], b'\n' | b'\r') {
                if i > start {
                    on_line(&String::from_utf8_lossy(&all[start..i]));
                }
                append(text, &all[start..=i]);
                start = i + 1;
            }
        }
        if n == 0 {
            if start < all.len() {
                append(text, &all[start..]);
                on_line(&String::from_utf8_lossy(&all[start..]));
            }
            return Ok(());
        }
    }
}

/// 运行一段 shell 命令。
pub async fn run(dir: &Path, command: &str, timeout: Duration) -> Result<Output> {
    run_args(dir, &shell(command), &[], timeout).await
}

/// 交给 shell 运行这段命令的参数。
pub fn shell(command: &str) -> [String; 3] {
    ["sh".into(), "-c".into(), command.into()]
}

/// 直接启动程序，参数原样传，不经过 shell。`envs` 另加的环境变量（比如现取的密码）只给这个进程。
pub async fn run_args(dir: &Path, argv: &[String], envs: &[(String, String)], timeout: Duration) -> Result<Output> {
    run_watched(dir, argv, envs, timeout, &|_| {}).await
}

/// 同 [`run_args`]，另外每出来一行（标准输出或错误输出）就调用 `on_line`，用来看跑到哪了。
pub async fn run_watched(dir: &Path, argv: &[String], envs: &[(String, String)], timeout: Duration, on_line: &(dyn Fn(&str) + Sync)) -> Result<Output> {
    let (program, args) = argv.split_first().context("没有要运行的命令")?;
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args)
        .current_dir(dir)
        .envs([("CI", "true"), ("GIT_TERMINAL_PROMPT", "0"), ("NO_COLOR", "1"), ("TERM", "dumb"), ("PYTHONDONTWRITEBYTECODE", "1")])
        .envs(envs.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let shown = if program == "sh" { args.last().cloned().unwrap_or_default() } else { program.clone() };
    let mut child = cmd.spawn().with_context(|| format!("无法运行 {shown}"))?;
    let pid = child.id().context("进程一启动就结束了")?;
    let _group = Group(pid);
    let Some(_registered) = proc_registry::register(pid) else { bail!("应用正在退出") };
    let (stdout, stderr) = (child.stdout.take().context("读不到标准输出")?, child.stderr.take().context("读不到错误输出")?);
    let text = Mutex::new(Vec::new());
    let all = async {
        let reading = async { tokio::try_join!(read_lines(stdout, &text, on_line), read_lines(stderr, &text, on_line)) };
        tokio::pin!(reading);
        let (status, read) = tokio::select! {
            status = child.wait() => (status?, false),
            done = &mut reading => {
                done?;
                (child.wait().await?, true)
            }
        };
        if !read {
            // 命令已经结束，它留在后台的进程还占着输出：先结束整组，再把已经写出来的读完，否则会一直等到超时。
            // 另起了一组的结束不掉，也不等它
            proc_registry::kill_now(pid as i32);
            if let Ok(done) = tokio::time::timeout(LEFTOVER, reading).await {
                done?;
            }
        }
        std::io::Result::Ok(status)
    };
    let status = match tokio::time::timeout(timeout, all).await {
        Ok(status) => Some(status.with_context(|| format!("等待 {shown} 结束时出错"))?),
        Err(_) => None,
    };
    let text = String::from_utf8_lossy(&text.into_inner().unwrap_or_else(|e| e.into_inner())).into_owned();
    Ok(Output { code: status.and_then(|s| s.code()), timed_out: status.is_none(), text })
}
