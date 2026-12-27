//! 测试跑到哪了：边跑边读命令的输出，认出在跑哪个模块、哪个类、已经跑完多少条。
//!
//! 只在内存里，跑完就没了；磁盘上只记上次跑完用了多久、共多少条，用来估计还剩多少。
//! 认不出的框架只有输出行数。不保存也不显示输出原文，里面可能有密码。

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Progress {
    /// 脚本自己打印的小标题（`== 后端`）
    pub phase: String,
    /// 正在编译或测试的模块，带第几个：`demo-common（3/20）`
    pub module: String,
    /// 正在跑的测试类或测试
    pub current: String,
    pub done: u64,
    pub failed: u64,
    /// 输出了多少行；认不出测试时至少看得出还在动
    pub lines: u64,
    pub started: i64,
    /// 最近一次有输出的时间
    pub heard: i64,
    /// 上次完整跑完的
    pub last: Option<Last>,
    /// 这次一共要跑多少条；事先不知道是 0
    pub expected: u64,
    /// 当前这一段由汇总或累计数给出的条数，避免重复算
    #[serde(skip)]
    part: (u64, u64),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Last {
    pub done: u64,
    pub ms: u64,
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

type Key = (String, String);
static RUNNING: LazyLock<Mutex<HashMap<Key, Progress>>> = LazyLock::new(Default::default);

/// 一次运行。丢弃时（跑完、停止、出错）从“正在跑”里去掉。
pub(crate) struct Tracker {
    key: Key,
    file: PathBuf,
    what: String,
}

impl Tracker {
    /// `what`：同样的事下次还叫这个名字，据此找上次的用时。
    pub(crate) fn start(root: &Path, project_id: &str, thread: &str, what: &str) -> Self {
        let file = root.join("progress").join(format!("{project_id}.json"));
        let key = (project_id.to_string(), thread.to_string());
        let at = now();
        let last = read(&file).remove(what);
        RUNNING.lock().unwrap().insert(key.clone(), Progress { started: at, heard: at, last, ..Default::default() });
        Self { key, file, what: what.into() }
    }

    /// 事先知道要跑多少条，不和上次比，也不留给下次。
    pub(crate) fn expecting(root: &Path, project_id: &str, thread: &str, expected: u64) -> Self {
        let tracker = Self::start(root, project_id, thread, "");
        if let Some(p) = RUNNING.lock().unwrap().get_mut(&tracker.key) {
            p.expected = expected;
        }
        tracker
    }

    pub(crate) fn line(&self, line: &str) {
        if let Some(p) = RUNNING.lock().unwrap().get_mut(&self.key) {
            p.heard = now();
            p.read(line);
        }
    }

    /// 正常跑完才记：半路停下的条数和用时不能拿来估计下次。
    pub(crate) fn finished(self) -> Result<()> {
        let Some(p) = RUNNING.lock().unwrap().get(&self.key).cloned() else { return Ok(()) };
        let mut all = read(&self.file);
        all.insert(self.what.clone(), Last { done: p.done, ms: (now() - p.started).max(0) as u64 });
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&self.file, serde_json::to_string(&all)?)?;
        Ok(())
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        RUNNING.lock().unwrap().remove(&self.key);
    }
}

fn read(file: &Path) -> BTreeMap<String, Last> {
    // 只用来估计，坏了或没有就当没跑过
    std::fs::read_to_string(file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// 这个项目里正在跑的测试，按需求号（或单元测试页、用例页的编号）。
pub fn of(project_id: &str) -> BTreeMap<String, Progress> {
    RUNNING.lock().unwrap().iter().filter(|((p, _), _)| p == project_id).map(|((_, t), v)| (t.clone(), v.clone())).collect()
}

impl Progress {
    fn add(&mut self, done: u64, failed: u64) {
        self.done += done;
        self.failed += failed;
    }

    /// 同一段里的累计数：只加比之前多出来的。
    fn upto(&mut self, done: u64, failed: u64) {
        self.add(done.saturating_sub(self.part.0), failed.saturating_sub(self.part.1));
        self.part = (self.part.0.max(done), self.part.1.max(failed));
    }

    fn read(&mut self, raw: &str) {
        self.lines += 1;
        let line = plain(raw);
        let line = line.trim();
        if let Some(title) = line.strip_prefix("== ") {
            self.phase = short(title);
            self.module.clear();
            self.current.clear();
            self.part = (0, 0);
            return;
        }
        if self.maven(line) || self.vitest(line) || self.flutter(line) || self.go(line) {
            return;
        }
        // cargo：test a::b ... ok
        if let Some((name, result)) = line.strip_prefix("test ").and_then(|r| r.rsplit_once(" ... ")) {
            if ["ok", "FAILED"].contains(&result) || result.starts_with("ignored") {
                self.current = short(name);
                self.add(1, (result == "FAILED") as u64);
            }
        } else if let Some(rest) = line.strip_prefix("Compiling ") {
            self.module = short(&format!("编译 {}", rest.split(' ').next().unwrap_or("")));
        } else if let Some((name, result)) = line.split_once(' ').filter(|(n, _)| n.contains(".py")) {
            // pytest：t/a.py ..F. [ 40%]，或 -v 时 t/a.py::test_x PASSED [ 40%]
            let result = result.split('[').next().unwrap_or("").trim();
            if ["PASSED", "FAILED", "ERROR", "SKIPPED", "XFAIL", "XPASS"].contains(&result) {
                self.current = short(name);
                self.add(1, matches!(result, "FAILED" | "ERROR") as u64);
            } else if !result.is_empty() && result.chars().all(|c| ".FEsxX".contains(c)) {
                self.current = short(name);
                self.add(result.len() as u64, result.matches(['F', 'E']).count() as u64);
            }
        }
    }

    fn maven(&mut self, line: &str) -> bool {
        let Some((_, text)) = line.strip_prefix('[').and_then(|r| r.split_once("] ")) else { return false };
        if let Some(rest) = text.strip_prefix("Building ") {
            let place = rest.rsplit_once('[').and_then(|(_, n)| n.strip_suffix(']')).filter(|n| n.contains('/'));
            let name = rest.split(' ').next().unwrap_or("");
            self.module = short(&place.map_or(name.to_string(), |n| format!("{name}（{n}）")));
            self.current.clear();
        } else if let Some(class) = text.strip_prefix("Running ") {
            self.current = short(class.rsplit('.').next().unwrap_or(class));
        } else if text.starts_with("Tests run: ") && text.contains("Time elapsed") {
            // 每个类一行带用时；模块末尾的合计不带，不能再算一遍
            let number = |label: &str| text.split_once(label).and_then(|(_, r)| leading(r)).unwrap_or(0);
            self.add(number("Tests run: "), number("Failures: ") + number("Errors: "));
        } else {
            return false;
        }
        true
    }

    /// 逐个文件的 `✓ a.test.ts (5 tests | 1 failed) 12ms` 和最后的 `Tests  1 failed | 98 passed (99)`。
    /// 输出到管道时可能只有后一种，两种都有时只补差的。
    fn vitest(&mut self, line: &str) -> bool {
        if line.starts_with("RUN  v") {
            self.part = (0, 0);
            return true;
        }
        let before = |text: &str, word: &str| text.split_once(word).and_then(|(l, _)| l.trim_end().rsplit([' ', '(']).next().and_then(|n| n.parse().ok())).unwrap_or(0);
        if let Some(rest) = line.strip_prefix("Tests  ")
            && let Some(total) = rest.rsplit_once('(').and_then(|(_, n)| n.trim_end().strip_suffix(')')).and_then(|n| n.parse().ok())
        {
            self.upto(total, before(rest, " failed"));
            return true;
        }
        if let Some(rest) = line.strip_prefix(['✓', '❯', '×'])
            && let Some((name, tail)) = rest.split_once('(')
            && let Some(total) = leading(tail).filter(|_| tail.contains(" test"))
        {
            self.current = short(name.trim());
            let (done, failed) = (self.part.0 + total, self.part.1 + before(tail, " failed"));
            self.upto(done, failed);
            return true;
        }
        false
    }

    /// `00:05 +12 ~1 -1: 测试名`：累计的过了、跳过、没过。
    fn flutter(&mut self, line: &str) -> bool {
        let Some((clock, rest)) = line.split_once(" +") else { return false };
        if clock.len() < 5 || !clock.chars().all(|c| c.is_ascii_digit() || c == ':') {
            return false;
        }
        let Some((counts, name)) = rest.split_once(": ") else { return false };
        let of = |sign: char| counts.split(' ').find_map(|c| if sign == '+' { c.parse().ok() } else { c.strip_prefix(sign)?.parse().ok() }).unwrap_or(0);
        let (passed, skipped, failed): (u64, u64, u64) = (of('+'), of('~'), of('-'));
        self.current = short(name.rsplit('/').next().unwrap_or(name));
        self.upto(passed + skipped + failed, failed);
        true
    }

    fn go(&mut self, line: &str) -> bool {
        if line.starts_with("{\"") {
            let Ok(e) = serde_json::from_str::<serde_json::Value>(line) else { return false };
            let (Some(action), Some(test)) = (e["Action"].as_str(), e["Test"].as_str()) else { return false };
            self.go_test(action, test);
            return true;
        }
        for (sign, action) in [("--- PASS: ", "pass"), ("--- FAIL: ", "fail"), ("--- SKIP: ", "skip")] {
            if let Some(rest) = line.strip_prefix(sign) {
                self.go_test(action, rest.split(' ').next().unwrap_or(""));
                return true;
            }
        }
        false
    }

    fn go_test(&mut self, action: &str, test: &str) {
        self.current = short(test);
        // 子测试归在它的测试里，不另外算
        if !test.contains('/') && ["pass", "fail", "skip"].contains(&action) {
            self.add(1, (action == "fail") as u64);
        }
    }
}

fn leading(text: &str) -> Option<u64> {
    text[..text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len())].parse().ok()
}

fn short(text: &str) -> String {
    text.trim().chars().take(80).collect()
}

/// 去掉颜色。
fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            chars.by_ref().find(|c| c.is_ascii_alphabetic());
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(lines: &str) -> Progress {
        let mut p = Progress::default();
        lines.lines().for_each(|l| p.read(l));
        p
    }

    #[test]
    fn maven_counts_each_class_once() {
        let p = after("== 后端\n[INFO] Building demo-common 0.0.1                [3/8]\n[INFO] Running a.b.OneTest\n[INFO] Tests run: 4, Failures: 0, Errors: 0, Skipped: 1, Time elapsed: 0.05 s -- in a.b.OneTest\n[INFO] Running a.b.TwoTest\n[ERROR] Tests run: 3, Failures: 1, Errors: 1, Skipped: 0, Time elapsed: 0.1 s <<< FAILURE! -- in a.b.TwoTest\n[ERROR] Tests run: 7, Failures: 1, Errors: 1, Skipped: 1\n");
        assert_eq!((p.phase.as_str(), p.module.as_str(), p.current.as_str(), p.done, p.failed), ("后端", "demo-common（3/8）", "TwoTest", 7, 2));
        let p = after("[INFO] Running a.OneTest\n[INFO] Building web 1.0 [4/8]");
        assert_eq!((p.module.as_str(), p.current.as_str()), ("web（4/8）", ""), "换模块后不留上一个类");
    }

    #[test]
    fn a_vitest_summary_only_fills_what_files_did_not_report() {
        assert_eq!(after(" RUN  v4.1.12 /x\n\n Test Files  10 passed (10)\n      Tests  99 passed (99)").done, 99);
        let p = after(" RUN  v3.0.0 /x\n ✓ src/a.test.ts (5 tests) 3ms\n ❯ src/b.test.ts (4 tests | 1 failed) 9ms\n   × 加法 2ms\n      Tests  1 failed | 8 passed (9)");
        assert_eq!((p.done, p.failed, p.current.as_str()), (9, 1, "src/b.test.ts"));
        // 两个网页各跑一次
        let p = after("== 用户端\n RUN  v4 /x\n Tests  99 passed (99)\n== 后台\n RUN  v4 /y\n Tests  50 passed (50)");
        assert_eq!((p.done, p.phase.as_str()), (149, "后台"));
    }

    #[test]
    fn other_frameworks() {
        let p = after("   Compiling demo v0.1.0 (/x)\ntest t::a ... ok\ntest t::b ... FAILED\ntest t::c ... ignored, 慢\ntest result: FAILED. 1 passed; 1 failed");
        assert_eq!((p.done, p.failed, p.module.as_str(), p.current.as_str()), (3, 1, "编译 demo", "t::c"));
        let p = after("{\"Action\":\"run\",\"Package\":\"d\",\"Test\":\"TestA\"}\n{\"Action\":\"pass\",\"Package\":\"d\",\"Test\":\"TestA/子\"}\n{\"Action\":\"pass\",\"Package\":\"d\",\"Test\":\"TestA\"}\n{\"Action\":\"fail\",\"Package\":\"d\",\"Test\":\"TestB\"}\n{\"Action\":\"fail\",\"Package\":\"d\"}");
        assert_eq!((p.done, p.failed, p.current.as_str()), (2, 1, "TestB"));
        assert_eq!(after("--- PASS: TestA (0.00s)\n    --- PASS: TestA/x (0.00s)\n--- FAIL: TestB (0.00s)").done, 2);
        let p = after("t/a.py ..F.   [ 40%]\nt/b.py::test_x PASSED [ 50%]\nt/b.py::test_y FAILED [ 60%]\nt/b.py something else");
        assert_eq!((p.done, p.failed), (6, 2));
        let p = after("00:01 +1: /x/a_test.dart: 一\n00:02 +2 ~1: /x/a_test.dart: 二\n00:03 +2 ~1 -1: /x/a_test.dart: 三 [E]\n00:03 +2 ~1 -1: Some tests failed.");
        assert_eq!((p.done, p.failed), (4, 1));
    }

    #[test]
    fn unknown_output_still_counts_lines_and_is_never_kept() {
        let p = after("\u{1b}[32mpassword=abc\u{1b}[0m\n随便什么 (3)\n: \n+\n");
        assert_eq!(p, Progress { lines: 4, ..Default::default() });
    }

    #[test]
    fn the_last_full_run_is_remembered_and_a_stopped_one_is_not() {
        let root = tempfile::tempdir().unwrap();
        let start = || Tracker::start(root.path(), "p-progress", "001", "scripts/unit");
        let t = start();
        t.line("test a ... ok");
        assert_eq!((of("p-progress")["001"].done, of("p-progress")["001"].last.is_none()), (1, true));
        t.finished().unwrap();
        assert!(of("p-progress").is_empty());
        drop(start());
        let t = start();
        assert_eq!(of("p-progress")["001"].last.as_ref().unwrap().done, 1);
        drop(t);
    }
}
