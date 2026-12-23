//! 基线：运行人确认过的命令，记下哪些通过、哪些本来就失败。

use super::report::Command;
use anyhow::Result;
use crewforge_engine::command::run as shell;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, Instant};

const OUTPUT_KEEP: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Passed,
    Failed,
    /// 两次结果不一样
    Flaky,
    Timeout,
    /// 依赖没装好，没有运行
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub kind: String,
    pub command: String,
    pub status: Status,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    /// 每次都失败的测试
    pub failing: Vec<String>,
    /// 时好时坏的测试
    pub flaky: Vec<String>,
    /// 失败的都认得出是哪些测试；通过时也为真
    pub parsed: bool,
    /// 输出里看得出这台电脑缺什么（没装的工具、没启动的 Docker）：先准备好再跑，不该当成项目的旧缺陷
    #[serde(default)]
    pub missing: Vec<String>,
    pub output: String,
}

/// 单元测试门禁能怎么设。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// 全部通过：直接接入
    Ready,
    /// 有失败，但认得出是哪些：排除并登记后接入
    Excludable,
    /// 没有测试命令：待定
    NoTests,
    /// 跑不起来，或认不出是哪些失败：待定
    Unusable,
}

pub fn verdict(outcomes: &[Outcome]) -> Verdict {
    let tests: Vec<&Outcome> = outcomes.iter().filter(|o| o.kind == "test").collect();
    if tests.is_empty() {
        Verdict::NoTests
    } else if tests.iter().all(|o| o.status == Status::Passed) {
        Verdict::Ready
    } else if tests.iter().all(|o| matches!(o.status, Status::Passed | Status::Failed | Status::Flaky) && o.parsed) {
        Verdict::Excludable
    } else {
        Verdict::Unusable
    }
}

/// 按安装、构建、静态检查、测试的顺序运行。安装失败时后面的结果没有意义，不再运行。
pub async fn run(dir: &Path, commands: &[Command], timeout: Duration, done: &(dyn Fn(&Outcome) -> Result<()> + Sync)) -> Result<Vec<Outcome>> {
    let mut outcomes: Vec<Outcome> = Vec::new();
    for kind in super::report::KINDS {
        for c in commands.iter().filter(|c| c.kind == *kind) {
            let skip = *kind != "install" && outcomes.iter().any(|o| o.kind == "install" && o.status != Status::Passed);
            let outcome = if skip { skipped(c) } else { one(dir, c, timeout).await? };
            done(&outcome)?;
            outcomes.push(outcome);
        }
    }
    Ok(outcomes)
}

fn skipped(c: &Command) -> Outcome {
    Outcome { kind: c.kind.clone(), command: c.command.clone(), status: Status::Skipped, exit_code: None, duration_ms: 0, failing: Vec::new(), flaky: Vec::new(), parsed: false, missing: Vec::new(), output: String::new() }
}

async fn one(dir: &Path, c: &Command, timeout: Duration) -> Result<Outcome> {
    let started = Instant::now();
    let mut outcome = skipped(c);
    // 测试跑两次，看得出时好时坏的
    let times = if c.kind == "test" { 2 } else { 1 };
    let mut runs: Vec<(bool, Option<BTreeSet<String>>)> = Vec::new();
    for _ in 0..times {
        let out = shell(dir, &c.command, timeout).await?;
        let ok = out.code == Some(0);
        outcome.exit_code = out.code;
        if out.timed_out {
            outcome.status = Status::Timeout;
            outcome.output = format!("超过 {} 秒没有结束，已终止", timeout.as_secs());
            outcome.duration_ms = started.elapsed().as_millis() as u64;
            return Ok(outcome);
        }
        if !ok {
            outcome.missing = missing_tools(&out.text);
            outcome.missing.extend(not_running(&out.text));
        }
        // 留最后一次失败的输出；都通过时留最后一次的
        if !ok || runs.iter().all(|(ok, _)| *ok) {
            outcome.output = tail(&out.text);
        }
        // 失败了却一个测试名都认不出，多半是编译或环境错误
        let names = if ok { Some(BTreeSet::new()) } else { failures(&c.command, &out.text).filter(|n| !n.is_empty()) };
        runs.push((ok, names));
    }
    outcome.duration_ms = started.elapsed().as_millis() as u64;
    outcome.parsed = runs.iter().all(|(_, n)| n.is_some());
    let sets: Vec<&BTreeSet<String>> = runs.iter().filter_map(|(_, n)| n.as_ref()).collect();
    if outcome.parsed {
        let all: BTreeSet<&String> = sets.iter().flat_map(|s| s.iter()).collect();
        let (steady, flaky): (Vec<_>, Vec<_>) = all.into_iter().partition(|n| sets.iter().all(|s| s.contains(*n)));
        outcome.failing = steady.into_iter().cloned().collect();
        outcome.flaky = flaky.into_iter().cloned().collect();
    }
    outcome.status = if runs.iter().all(|(ok, _)| *ok) {
        Status::Passed
    } else if runs.iter().any(|(ok, _)| *ok) || !outcome.flaky.is_empty() {
        Status::Flaky
    } else {
        Status::Failed
    };
    if outcome.status == Status::Flaky && outcome.exit_code == Some(0) {
        outcome.exit_code = None;
    }
    Ok(outcome)
}

/// 输出里报“找不到程序”的工具名。
fn missing_tools(output: &str) -> Vec<String> {
    let mut found = BTreeSet::new();
    for line in output.lines() {
        // node：spawn /x/dart ENOENT；go：exec: "dart": executable file not found；sh：sh: dart: command not found；zsh：command not found: dart
        let name = if let Some((_, rest)) = line.split_once("spawn ") {
            rest.split_once(" ENOENT").map(|(n, _)| n)
        } else if let Some((before, _)) = line.split_once(": executable file not found") {
            before.rsplit_once("exec: ").map(|(_, n)| n)
        } else if let Some((_, rest)) = line.split_once("command not found: ") {
            Some(rest)
        } else if let Some((before, _)) = line.split_once(": command not found") {
            before.rsplit(": ").next()
        } else {
            None
        };
        if let Some(name) = name.map(|n| n.trim().trim_matches('"').rsplit('/').next().unwrap_or("")).filter(|n| !n.is_empty() && !n.contains(' ')) {
            found.insert(name.to_string());
        }
    }
    found.into_iter().collect()
}

/// 输出里报没启动的服务。和缺工具不同，这一定不是脚本或文档写错，改文件没有用。
pub fn not_running(output: &str) -> Vec<String> {
    let mut found = BTreeSet::new();
    for line in output.lines() {
        if line.contains("Cannot connect to the Docker daemon") {
            found.insert("正在运行的 Docker".to_string());
        } else if let Some((_, name)) = line.split_once("No such container: ") {
            found.insert(format!("Docker 容器 {}", name.trim()));
        } else if let Some((_, rest)) = line.split_once("Error response from daemon: ")
            && let Some((name, _)) = rest.split_once(" is not running")
        {
            // 有的版本写 “container 编号”，有的写 “Container 编号”
            let id = name.split_whitespace().last().unwrap_or(name);
            found.insert(format!("正在运行的 Docker 容器 {}", id.chars().take(12).collect::<String>()));
        }
    }
    found.into_iter().collect()
}

fn tail(text: &str) -> String {
    let count = text.chars().count();
    if count <= OUTPUT_KEEP { text.to_string() } else { format!("…（前面的省略）\n{}", text.chars().skip(count - OUTPUT_KEEP).collect::<String>()) }
}

/// 从输出里认出失败的测试。按输出的写法认，不看命令名：命令常常是 make test、npm test 这样的包装。
/// 一个都认不出返回 None。
fn failures(command: &str, output: &str) -> Option<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    let mut maven = false;
    // node --test：结尾的汇总先写“test at 文件:行:列”再写失败的测试，前面的明细没有文件名；有汇总就用汇总
    let mut node_file: Option<&str> = None;
    let (mut node_named, mut node_plain) = (BTreeSet::new(), BTreeSet::new());
    let mut add = |name: &str| {
        let name = name.trim();
        if !name.is_empty() {
            found.insert(name.to_string());
        }
    };
    let go = command.contains("go test") || output.contains("--- FAIL: ");
    for line in output.lines() {
        let line = line.trim_end();
        let t = line.trim_start();
        // cargo：test a::b ... FAILED；unittest -v：test_x (mod.Case.test_x) ... FAIL 由下面的汇总行认
        if let Some(name) = t.strip_prefix("test ").and_then(|r| r.strip_suffix(" ... FAILED")) {
            add(name);
        // pytest：FAILED tests/a.py::test_x - 原因 / ERROR tests/b.py
        } else if let Some(rest) = line.strip_prefix("FAILED ").or_else(|| line.strip_prefix("ERROR ")).filter(|r| r.contains(".py")) {
            add(rest.split(" - ").next().unwrap_or(rest));
        // unittest：FAIL: test_x (tests.test_a.Case.test_x)
        } else if let Some(rest) = line.strip_prefix("FAIL: ").or_else(|| line.strip_prefix("ERROR: ")).filter(|r| r.contains(" (") && r.ends_with(')')) {
            add(rest);
        // go：--- FAIL: TestA/sub (0.00s)
        } else if let Some(rest) = t.strip_prefix("--- FAIL: ") {
            add(rest.split_whitespace().next().unwrap_or(""));
        // gradle：OrderTest > shouldPay FAILED
        } else if let Some(name) = t.strip_suffix(" FAILED").filter(|n| n.contains(" > ") && !n.starts_with("> ")) {
            add(name);
        // jest / vitest：FAIL src/a.test.ts > adds
        } else if let Some(rest) = t.strip_prefix("FAIL ").filter(|_| !go) {
            add(rest);
        } else if let Some(at) = line.strip_prefix("test at ") {
            // 去掉行列号：代码一动就变
            node_file = at.rsplitn(3, ':').nth(2);
        } else if let Some((name, _)) = t.strip_prefix("✖ ").filter(|r| r.ends_with("ms)")).and_then(|r| r.rsplit_once(" (")) {
            match node_file.take() {
                Some(file) => node_named.insert(format!("{file} > {name}")),
                None => node_plain.insert(name.to_string()),
            };
        } else if line.starts_with("[ERROR] Failures:") || line.starts_with("[ERROR] Errors:") {
            maven = true;
        } else if maven {
            // maven：上面两行之后缩进的条目 [ERROR]   OrderTest.shouldPay:42 原因
            match line.strip_prefix("[ERROR]   ") {
                Some(rest) => {
                    let name = rest.split([':', ' ']).next().unwrap_or("");
                    if name.contains('.') {
                        add(name);
                    }
                }
                None => maven = line.starts_with("[ERROR] ") && line.len() > 8,
            }
        }
    }
    found.extend(if node_named.is_empty() { node_plain } else { node_named });
    (!found.is_empty()).then_some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(command: &str, output: &str) -> Vec<String> {
        failures(command, output).unwrap_or_default().into_iter().collect()
    }

    #[test]
    fn failing_tests_are_recognised_for_common_runners() {
        assert_eq!(names("cargo test", "test a::ok ... ok\ntest a::bad ... FAILED\n"), ["a::bad"]);
        assert_eq!(names("make test", "FAILED tests/a.py::test_x - AssertionError: 1 != 2\nERROR tests/b.py\n"), ["tests/a.py::test_x", "tests/b.py"]);
        assert_eq!(names("python3 -m unittest", "FAIL: test_x (tests.test_a.Case.test_x)\nTraceback\nFAILED (failures=1)\n"), ["test_x (tests.test_a.Case.test_x)"]);
        assert_eq!(names("go test ./...", "--- FAIL: TestA (0.00s)\n    --- FAIL: TestA/sub (0.00s)\nFAIL\nFAIL\tpkg\t0.1s\n"), ["TestA", "TestA/sub"]);
        assert_eq!(names("./gradlew test", "> Task :test FAILED\nOrderTest > shouldPay FAILED\n"), ["OrderTest > shouldPay"]);
        assert_eq!(names("npm test", " FAIL  src/a.test.ts > adds\n"), ["src/a.test.ts > adds"]);
        let maven = "[ERROR] Failures: \n[ERROR]   OrderTest.shouldPay:42 expected 1\n[ERROR] Errors: \n[ERROR]   UserTest.load » NullPointer\n[INFO] \n[ERROR]   Other.x:1\n";
        assert_eq!(names("./mvnw test", maven), ["OrderTest.shouldPay", "UserTest.load"]);
        let node = "✔ 好的 (0.1ms)\n✖ 旧的 (坏了) (0.4ms)\nℹ fail 1\n\n✖ failing tests:\n\ntest at tests/a.test.ts:231:1\n✖ 旧的 (坏了) (0.4ms)\n  Error: X\n";
        assert_eq!(names("npm test", node), ["tests/a.test.ts > 旧的 (坏了)"]);
        assert_eq!(names("npm test", "✖ 只有明细 (1ms)\n"), ["只有明细"]);
        assert!(failures("npm test", "✖ 3 problems (3 errors, 0 warnings)\n").is_none(), "eslint 的汇总不是测试");
        assert!(failures("cargo test", "error[E0432]: unresolved import").is_none(), "编译错误认不出测试");
    }

    #[test]
    fn missing_tools_are_told_apart_from_failures() {
        let output = "Error: spawn /Users/x/flutter/bin/dart ENOENT\nexec: \"protoc\": executable file not found in $PATH\nsh: line 1: mvn: command not found\nzsh: command not found: pnpm\nsh: 1: 普通报错\n";
        assert_eq!(missing_tools(output), ["dart", "mvn", "pnpm", "protoc"]);
    }

    #[test]
    fn services_that_are_not_running_are_named() {
        assert_eq!(not_running("$ vitest run\nCannot connect to the Docker daemon at unix:///x/docker.sock. Is the docker daemon running?\n"), ["正在运行的 Docker"]);
        assert_eq!(not_running("Error response from daemon: No such container: mysql\n"), ["Docker 容器 mysql"]);
        assert_eq!(not_running("Error response from daemon: Container c123456789abcdef is not running\n"), ["正在运行的 Docker 容器 c123456789ab"]);
        assert!(not_running("AssertionError: 1 != 2\nConnection refused\n").is_empty(), "可能是代码的问题，不能一口咬定");
    }

    async fn result(kind: &str, command: &str) -> (tempfile::TempDir, Vec<Outcome>) {
        let dir = tempfile::tempdir().unwrap();
        let commands = [Command { kind: "test".into(), command: command.into(), basis: String::new() }, Command { kind: kind.into(), command: "echo 1 >> first; exit 1".into(), basis: String::new() }];
        let used = if kind.is_empty() { &commands[..1] } else { &commands[..] };
        let out = run(dir.path(), used, Duration::from_secs(20), &|_| Ok(())).await.unwrap();
        (dir, out)
    }

    #[tokio::test]
    async fn verdict_follows_what_can_be_told_apart() {
        assert_eq!(verdict(&[]), Verdict::NoTests);
        assert_eq!(verdict(&result("", "true").await.1), Verdict::Ready);
        let (_d, out) = result("", "echo 'test a::bad ... FAILED'; exit 1").await;
        assert_eq!((out[0].status, out[0].failing.as_slice(), verdict(&out)), (Status::Failed, &["a::bad".to_string()][..], Verdict::Excludable));
        let (_d, out) = result("", "echo 编译错误; exit 1").await;
        assert_eq!((out[0].parsed, verdict(&out)), (false, Verdict::Unusable));
        // 第一次失败，第二次通过
        let (_d, out) = result("", "test -f seen || { touch seen; echo 'test a::wobbly ... FAILED'; exit 1; }").await;
        assert_eq!((out[0].status, out[0].flaky.as_slice(), out[0].failing.is_empty()), (Status::Flaky, &["a::wobbly".to_string()][..], true));
        assert!(out[0].output.contains("a::wobbly"), "留失败那次的输出");
        assert_eq!(verdict(&out), Verdict::Excludable);
    }

    #[tokio::test]
    async fn nothing_else_runs_when_install_fails() {
        let (dir, out) = result("install", "touch ran").await;
        assert_eq!(out.iter().map(|o| (o.kind.as_str(), o.status)).collect::<Vec<_>>(), [("install", Status::Failed), ("test", Status::Skipped)]);
        assert!(!dir.path().join("ran").exists());
        assert_eq!(verdict(&out), Verdict::Unusable);
    }

    #[tokio::test]
    async fn static_checks_do_not_decide_the_test_gate() {
        let (_d, out) = result("check", "true").await;
        assert_eq!(out.iter().map(|o| (o.kind.as_str(), o.status)).collect::<Vec<_>>(), [("check", Status::Failed), ("test", Status::Passed)]);
        assert_eq!(verdict(&out), Verdict::Ready);
    }
}
