//! 员工 CLI 进程登记：应用退出时终止它们，下次启动时清理上次遗留的孤儿。
//!
//! 员工进程放在独立的进程组里（便于整体终止），所以应用退出时它们不会跟着退出，
//! 会继续在员工的工作区里改文件，却没有任何人读它们的输出。这里登记每个进程的 pid（同时写到数据目录下的文件里，
//! 应用崩溃也不丢），退出时统一终止；启动时把文件里还活着、并且启动时间对得上的进程终止掉。
//!
//! 文件格式（`scripts/wait-idle.sh` 也读它）：第一行是写它的应用 `app\t进程号\t启动时间`，应用还开着时别的实例不碰这个文件；
//! 之后一行一个进程：常驻的（产品服务、Chrome、模拟器）是 `进程号\t启动时间`，正在执行的（会话、检查）后面多一列 `busy`。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

struct Entry {
    /// 读不到时是 None，下次启动时按命令行认
    started: Option<String>,
    /// 常驻的：重装应用前不用等它结束
    resident: bool,
}

struct Reg {
    pids: BTreeMap<i32, Entry>,
    file: Option<PathBuf>,
    /// 应用正在退出：之后再起的员工进程不再登记、直接终止（否则会成为没人管的孤儿）
    shutdown: bool,
}

impl Reg {
    /// 登记一个新进程；已经在退出中就不登记，返回 false。
    fn add(&mut self, pid: i32, entry: Entry) -> bool {
        if self.shutdown { return false; }
        self.pids.insert(pid, entry);
        true
    }
}

fn reg() -> &'static Mutex<Reg> {
    static R: OnceLock<Mutex<Reg>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Reg { pids: BTreeMap::new(), file: None, shutdown: false }))
}

fn persist(r: &Reg) {
    if let Some(f) = &r.file {
        let mut text = me().clone();
        for (pid, entry) in &r.pids {
            match &entry.started {
                None => text.push_str(&format!("{pid}\n")),
                Some(t) if entry.resident => text.push_str(&format!("{pid}\t{t}\n")),
                Some(t) => text.push_str(&format!("{pid}\t{t}\tbusy\n")),
            }
        }
        let _ = std::fs::write(f, text);
    }
}

/// 登记文件的第一行：写它的是哪个应用进程。
fn me() -> &'static String {
    static ME: OnceLock<String> = OnceLock::new();
    ME.get_or_init(|| {
        let pid = std::process::id();
        format!("app\t{pid}\t{}\n", started_at(pid as i32).unwrap_or_default())
    })
}

/// 写这个文件的应用是另一个进程，而且还开着。
fn owner_alive(file: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(file) else { return false };
    let Some(mut owner) = text.lines().next().and_then(|l| l.strip_prefix("app\t")).map(|l| l.split('\t')) else { return false };
    let (pid, started) = (owner.next().and_then(|p| p.parse::<i32>().ok()), owner.next());
    pid.is_some_and(|p| p != std::process::id() as i32 && started.is_some() && started_at(p).as_deref() == started)
}

/// 指向登记文件，并清理上次遗留的孤儿进程。返回清理了几个。应用启动时调用一次。
/// 同一个数据目录已经有应用开着（比如装好的在跑时又 `npm run tauri dev`）：那些进程是它的，不清理，也不写它的文件。
pub fn init(data_dir: &Path) -> usize {
    let file = data_dir.join("children.pids");
    if owner_alive(&file) {
        return 0;
    }
    let n = reap_orphans(&file);
    let mut r = reg().lock().unwrap();
    r.file = Some(file);
    persist(&r);
    n
}

/// 登记一个员工进程；返回的守卫在进程结束（或被丢弃）时自动取消登记。
/// 应用已经在退出时返回 None，并把这个进程直接终止（退出清理之后又起的进程，没人会再管它）。
pub fn register(pid: u32) -> Option<Registered> {
    add(pid, false)
}

/// 同 [`register`]，标明是常驻的：重装应用前不用等它结束。
pub fn register_started(pid: u32) -> Option<Registered> {
    add(pid, true)
}

fn add(pid: u32, resident: bool) -> Option<Registered> {
    let entry = Entry { started: started_at(pid as i32), resident };
    let mut r = reg().lock().unwrap();
    if !r.add(pid as i32, entry) {
        drop(r);
        kill_group(pid as i32, libc::SIGKILL);
        return None;
    }
    persist(&r);
    Some(Registered { pid: pid as i32 })
}

pub struct Registered {
    pid: i32,
}

impl Drop for Registered {
    fn drop(&mut self) {
        let mut r = reg().lock().unwrap();
        r.pids.remove(&self.pid);
        persist(&r);
    }
}

/// 是不是员工 CLI：避免 pid 被系统复用给别的程序后误杀。
fn looks_like_employee_cli(pid: i32) -> bool {
    let Ok(o) = std::process::Command::new("ps").args(["-o", "command=", "-p", &pid.to_string()]).output() else { return false };
    let cmd = String::from_utf8_lossy(&o.stdout);
    (cmd.contains("--session-id") || cmd.contains("--resume")) && (cmd.contains("stream-json") || cmd.contains("--output-format"))
}

/// 进程的启动时间；时区和语言固定，前后两次读到的写法才一样。进程不在了返回 None。
fn started_at(pid: i32) -> Option<String> {
    let out = std::process::Command::new("ps").args(["-o", "lstart=", "-p", &pid.to_string()]).env("LC_ALL", "C").env("TZ", "UTC").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// 请整组退出，等到都退出或超过 `grace` 再强制结束。
pub(crate) async fn stop_group(group: i32, grace: std::time::Duration) {
    let deadline = std::time::Instant::now() + grace;
    unsafe { libc::killpg(group, libc::SIGTERM) };
    while unsafe { libc::killpg(group, 0) } == 0 && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    kill_now(group);
}

/// 马上结束整组。
pub(crate) fn kill_now(group: i32) {
    unsafe { libc::killpg(group, libc::SIGKILL) };
}

/// 马上结束 `leader` 这一组，以及它起的所有后代：CLI 执行的命令常常自成一组，只杀组长或只杀这一组都会漏掉。
/// 先暂停再查，查的时候不会又起新的。`leader` 要是还没回收的子进程（编号不会被别的程序复用）。
pub(crate) fn kill_tree(leader: i32) {
    unsafe { libc::killpg(leader, libc::SIGSTOP) };
    let below = descendants(leader);
    for pid in &below {
        unsafe { libc::kill(*pid, libc::SIGSTOP) };
    }
    // 暂停之前刚起的
    for pid in below.into_iter().chain(descendants(leader)) {
        unsafe {
            // 它自己是组长时整组结束；不是的话没有这个组，不起作用
            libc::killpg(pid, libc::SIGKILL);
            libc::kill(pid, libc::SIGKILL);
        }
    }
    kill_now(leader);
}

fn descendants(root: i32) -> Vec<i32> {
    let Ok(out) = std::process::Command::new("ps").args(["-axo", "pid=,ppid="]).output() else { return Vec::new() };
    let text = String::from_utf8_lossy(&out.stdout);
    let all: Vec<(i32, i32)> = text
        .lines()
        .filter_map(|l| {
            let mut ids = l.split_whitespace().filter_map(|n| n.parse().ok());
            Some((ids.next()?, ids.next()?))
        })
        .collect();
    let mut found = vec![root];
    let mut next = 0;
    while next < found.len() {
        let parent = found[next];
        found.extend(all.iter().filter(|(_, p)| *p == parent).map(|(pid, _)| *pid));
        next += 1;
    }
    found.split_off(1)
}

fn kill_group(pid: i32, sig: i32) {
    #[cfg(unix)]
    unsafe {
        libc::killpg(pid, sig);
        libc::kill(pid, sig);
    }
}

fn alive(pid: i32) -> bool {
    #[cfg(unix)]
    { unsafe { libc::kill(pid, 0) == 0 } }
    #[cfg(not(unix))]
    { false }
}

/// 终止所有登记的员工进程（应用退出时调用）：先请它们退出，稍等仍在的再强制终止。
pub fn terminate_all() -> usize {
    let pids: Vec<i32> = {
        let mut r = reg().lock().unwrap();
        r.shutdown = true; // 从这一刻起新起的进程不再登记，直接终止
        r.pids.keys().copied().collect()
    };
    for p in &pids { kill_group(*p, libc::SIGTERM); }
    std::thread::sleep(std::time::Duration::from_millis(300));
    for p in &pids { if alive(*p) { kill_group(*p, libc::SIGKILL); } }
    let mut r = reg().lock().unwrap();
    r.pids.clear();
    persist(&r);
    pids.len()
}

/// 清理登记文件里上次遗留、还活着并且确实是当时那个进程的。
pub fn reap_orphans(file: &Path) -> usize {
    let Ok(text) = std::fs::read_to_string(file) else { return 0 };
    let mut n = 0;
    for line in text.lines() {
        let mut fields = line.split('\t');
        let Some(p) = fields.next().and_then(|p| p.trim().parse::<i32>().ok()) else { continue };
        let started = fields.next();
        let ours = match started {
            Some(t) => started_at(p).as_deref() == Some(t),
            None => looks_like_employee_cli(p),
        };
        if alive(p) && ours {
            kill_group(p, libc::SIGTERM);
            std::thread::sleep(std::time::Duration::from_millis(200));
            if alive(p) { kill_group(p, libc::SIGKILL); }
            n += 1;
        }
    }
    let _ = std::fs::write(file, "");
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;

    fn spawn_fake_cli() -> std::process::Child {
        // 命令行里带上员工 CLI 的特征参数，但实际只是 sleep
        let mut c = std::process::Command::new("sh");
        c.args(["-c", "sleep 60; :", "--session-id", "x", "--output-format", "stream-json"]);
        c.process_group(0);
        c.spawn().unwrap()
    }

    #[test]
    fn orphans_from_a_previous_run_are_reaped_but_unrelated_processes_are_not() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("children.pids");
        let mut orphan = spawn_fake_cli();
        let mut bystander = std::process::Command::new("sleep").arg("60").spawn().unwrap(); // 不是员工 CLI
        std::fs::write(&file, format!("{}\n{}\n999999\n", orphan.id(), bystander.id())).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(reap_orphans(&file), 1, "只清理看起来是员工 CLI 的");
        assert!(orphan.wait().is_ok(), "孤儿已终止");
        assert!(bystander.try_wait().unwrap().is_none(), "无关进程（pid 被复用的情形）不能误杀");
        let _ = bystander.kill();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "", "登记文件清空");
    }

    #[test]
    fn processes_recorded_with_a_start_time_are_reaped_only_when_it_matches() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("children.pids");
        let spawn = || std::process::Command::new("sleep").arg("60").process_group(0).spawn().unwrap();
        let (mut ours, mut reused) = (spawn(), spawn());
        let started = started_at(ours.id() as i32).unwrap();
        std::fs::write(&file, format!("{}\t{started}\n{}\tMon Jan  1 00:00:00 2001\n", ours.id(), reused.id())).unwrap();
        assert_eq!(reap_orphans(&file), 1);
        assert!(ours.wait().is_ok());
        assert!(reused.try_wait().unwrap().is_none(), "启动时间对不上的是别的程序，不能误关");
        let _ = reused.kill();
        let _ = reused.wait();
    }

    #[test]
    fn a_second_instance_leaves_the_running_ones_processes_alone() {
        let d = tempfile::tempdir().unwrap();
        let spawn = || std::process::Command::new("sleep").arg("60").process_group(0).spawn().unwrap();
        let (mut app, mut session) = (spawn(), spawn());
        let at = |c: &std::process::Child| started_at(c.id() as i32).unwrap();
        let text = format!("app\t{}\t{}\n{}\t{}\tbusy\n", app.id(), at(&app), session.id(), at(&session));
        let file = d.path().join("children.pids");
        std::fs::write(&file, &text).unwrap();
        assert!(owner_alive(&file));
        assert_eq!(init(d.path()), 0);
        assert!(session.try_wait().unwrap().is_none(), "另一个应用正在执行的会话不能杀");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text, "也不改它的登记");

        // 那个应用没了：它留下的就是孤儿
        app.kill().unwrap();
        app.wait().unwrap();
        assert!(!owner_alive(&file));
        assert_eq!(reap_orphans(&file), 1);
        session.wait().unwrap();
    }

    #[test]
    fn killing_a_tree_reaches_commands_in_their_own_process_group() {
        let d = tempfile::tempdir().unwrap();
        // set -m：后台命令自成一个进程组，和 Claude Code 起命令的方式一样
        let script = "set -m; (sleep 1; touch late) & echo $! > inner; wait";
        let mut leader = std::process::Command::new("bash").args(["-c", script]).current_dir(d.path()).process_group(0).spawn().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::fs::read_to_string(d.path().join("inner")).unwrap_or_default().trim().is_empty() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        kill_tree(leader.id() as i32);
        leader.wait().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1500));
        assert!(!d.path().join("late").exists(), "停止后它起的命令不能继续改文件");
    }

    #[test]
    fn a_process_started_after_shutdown_began_is_not_accepted() {
        let mut r = Reg { pids: BTreeMap::new(), file: None, shutdown: false };
        let entry = || Entry { started: None, resident: false };
        assert!(r.add(111, entry()) && r.pids.contains_key(&111));
        r.shutdown = true;
        assert!(!r.add(222, entry()) && !r.pids.contains_key(&222), "退出中：不登记，调用方要把它终止");
    }
}
