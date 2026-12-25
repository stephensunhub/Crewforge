//! 运行一条项目自己的命令（安装、构建、测试），拿到完整输出。
//!
//! 命令放在独立的进程组里：超时、被停下（future 被丢弃）或跑完时整组结束，不留下它起的后台进程；
//! 应用退出时由进程登记统一终止。没有沙箱，调用方要先得到人的同意。

use crate::proc_registry;
use anyhow::{Context, Result, bail};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

pub struct Output {
    /// None：超时，已终止
    pub code: Option<i32>,
    pub timed_out: bool,
    /// 标准输出在前，错误输出在后
    pub text: String,
}

struct Group(u32);

impl Drop for Group {
    fn drop(&mut self) {
        #[cfg(unix)]
        unsafe {
            libc::killpg(self.0 as i32, libc::SIGKILL);
        }
    }
}

/// 运行一段 shell 命令。
pub async fn run(dir: &Path, command: &str, timeout: Duration) -> Result<Output> {
    run_args(dir, &["sh".into(), "-c".into(), command.into()], &[], timeout).await
}

/// 直接启动程序，参数原样传，不经过 shell。`envs` 另加的环境变量（比如现取的密码）只给这个进程。
pub async fn run_args(dir: &Path, argv: &[String], envs: &[(String, String)], timeout: Duration) -> Result<Output> {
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
    let child = cmd.spawn().with_context(|| format!("无法运行 {shown}"))?;
    let pid = child.id().context("进程一启动就结束了")?;
    let _group = Group(pid);
    let Some(_registered) = proc_registry::register(pid) else { bail!("应用正在退出") };
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(out) => {
            let out = out.with_context(|| format!("等待 {shown} 结束时出错"))?;
            let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
            Ok(Output { code: out.status.code(), timed_out: false, text })
        }
        Err(_) => Ok(Output { code: None, timed_out: true, text: String::new() }),
    }
}
