//! Rust（cargo）、Go、pytest、Vitest 的内置配方，和清单里自己写的配方。它们都是“拼命令、读输出”，只有细节不同。
//! Maven 要扫源码、读固定位置的报告，单独在 `maven.rs`。

use super::manifest::{Reading, Suite};
use super::report::{self, Seen, base};
use super::{Job, Listed};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 列测试可能要先编译，给足时间；它在后台跑，不拖住页面。
const LISTING: Duration = Duration::from_secs(30 * 60);

type Envs = [(String, String)];

/// 一次命令：跑哪个文件（或包、目标），其中几条还是全部（names 空）。
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub module: String,
    pub group: String,
    pub names: Vec<String>,
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

/// 启动用的程序；清单里写了 program（如 `uv run pytest`）就用它。
fn program(suite: &Suite, dir: &Path) -> Result<Vec<String>> {
    if !suite.program.is_empty() {
        return Ok(suite.program.clone());
    }
    Ok(match suite.framework.as_str() {
        "cargo" => words(&["cargo"]),
        "go" => words(&["go"]),
        // 用项目自己装的那个版本；依赖可能装在上级目录
        "vitest" => {
            let found = dir.ancestors().map(|d| d.join("node_modules/.bin/vitest")).find(|p| p.is_file());
            vec![found.context("还没有装 vitest，先装这个目录的依赖")?.to_string_lossy().into_owned()]
        }
        _ => words(&["python3", "-m", "pytest"]),
    })
}

/// 正则里的特殊字符加反斜杠。
pub fn escaped(name: &str) -> String {
    name.chars().flat_map(|c| if r"\.+*?()|[]{}^$".contains(c) { vec!['\\', c] } else { vec![c] }).collect()
}

/// 清单里登记过、跑整个文件时不跑的测试名。
fn excluded<'a>(suite: &'a Suite, group: &str) -> Vec<&'a str> {
    suite.exclude.iter().filter_map(|e| e.split_once('#')).filter(|(g, _)| *g == group).map(|(_, n)| n).collect()
}

pub fn whole_group_excluded(suite: &Suite, group: &str) -> bool {
    suite.exclude.iter().any(|e| e == group)
}

/// 列出来的，和没列成的文件或包（多半编译不过、加载不了）。
#[derive(Debug, Default, PartialEq)]
pub struct Found {
    pub listed: Vec<Listed>,
    pub broken: Vec<String>,
}

impl From<Vec<Listed>> for Found {
    fn from(listed: Vec<Listed>) -> Self {
        Self { listed, broken: Vec::new() }
    }
}

pub async fn list(suite: &Suite, dir: &Path, envs: &Envs) -> Result<Found> {
    let found = match suite.framework.as_str() {
        "cargo" => cargo_list(suite, dir, envs).await?.into(),
        "go" => go_list(suite, dir, envs).await?,
        "pytest" => pytest_list(suite, dir, envs).await?,
        "vitest" => vitest_list(suite, dir, envs).await?.into(),
        _ => declared_list(suite, dir, envs).await?.into(),
    };
    if found.listed.is_empty() {
        bail!("一个测试都没列出来");
    }
    Ok(found)
}

async fn output(dir: &Path, argv: &[String], envs: &Envs) -> Result<(bool, String)> {
    let out = crewforge_engine::command::run_args(dir, argv, envs, LISTING).await?;
    if out.timed_out {
        bail!("列测试超过 {} 分钟，已终止", LISTING.as_secs() / 60);
    }
    Ok((out.code == Some(0), out.text))
}

fn listed(groups: BTreeMap<(String, String), Vec<String>>) -> Vec<Listed> {
    groups.into_iter().filter(|(_, t)| !t.is_empty()).map(|((module, group), tests)| Listed { module, group, tests }).collect()
}

/// 编译出每个测试程序，再问它有哪些测试。模块是包名，“文件”是目标：lib、bin:名字、test:名字。
async fn cargo_list(suite: &Suite, dir: &Path, envs: &Envs) -> Result<Vec<Listed>> {
    let mut argv = program(suite, dir)?;
    let mut meta = argv.clone();
    meta.extend(words(&["metadata", "--no-deps", "--format-version", "1"]));
    let (ok, text) = output(dir, &meta, envs).await?;
    let meta: Value = text.lines().find_map(|l| serde_json::from_str(l).ok()).filter(|_| ok).with_context(|| format!("cargo metadata 没成：\n{}", crate::implement::tail(&text)))?;
    let names: BTreeMap<&str, &str> = meta["packages"].as_array().into_iter().flatten().filter_map(|p| Some((p["id"].as_str()?, p["name"].as_str()?))).collect();
    argv.extend(words(&["test", "--workspace", "--no-run", "--message-format=json"]));
    argv.extend(suite.args.iter().cloned());
    let (ok, text) = output(dir, &argv, envs).await?;
    if !ok {
        bail!("测试编译没通过：\n{}", crate::implement::tail(&text));
    }
    let mut groups = BTreeMap::new();
    for m in text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        let (Some(program), true) = (m["executable"].as_str(), m["profile"]["test"] == true) else { continue };
        let Some(package) = m["package_id"].as_str().and_then(|id| names.get(id)) else { continue };
        let name = m["target"]["name"].as_str().unwrap_or_default();
        let group = match m["target"]["kind"][0].as_str() {
            Some("bin") => format!("bin:{name}"),
            Some("test") => format!("test:{name}"),
            Some("example" | "bench") => continue,
            _ => "lib".into(),
        };
        // 不用标准测试框架的目标（harness = false）答不上来，跳过
        let (ok, text) = output(dir, &words(&[program, "--list", "--format", "terse"]), envs).await?;
        if ok {
            groups.insert((package.to_string(), group), text.lines().filter_map(|l| l.strip_suffix(": test")).map(str::to_string).collect());
        }
    }
    Ok(listed(groups))
}

async fn go_list(suite: &Suite, dir: &Path, envs: &Envs) -> Result<Found> {
    let mut argv = program(suite, dir)?;
    argv.extend(words(&["test", "-list", "^(Test|Example|Fuzz)", "-json"]));
    argv.extend(suite.args.iter().cloned());
    argv.push("./...".into());
    let (_, text) = output(dir, &argv, envs).await?;
    let mut groups: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    // 有的包编译不过时别的包照样列，它自己报 fail：记下来，不能当成没有测试
    let mut broken = Vec::new();
    for e in text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        if e["Action"] == "fail" {
            broken.extend(e["Package"].as_str().map(str::to_string));
        }
        if e["Action"] != "output" {
            continue;
        }
        let (Some(package), Some(name)) = (e["Package"].as_str(), e["Output"].as_str().map(str::trim)) else { continue };
        if ["Test", "Example", "Fuzz"].iter().any(|p| name.starts_with(p)) && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            groups.entry((String::new(), package.into())).or_default().push(name.into());
        }
    }
    if groups.is_empty() {
        bail!("一个测试都没列出来。输出末尾：\n{}", crate::implement::tail(&text));
    }
    Ok(Found { listed: listed(groups), broken })
}

async fn pytest_list(suite: &Suite, dir: &Path, envs: &Envs) -> Result<Found> {
    let mut argv = program(suite, dir)?;
    argv.extend(words(&["--collect-only", "-q"]));
    argv.extend(suite.args.iter().cloned());
    let (ok, text) = output(dir, &argv, envs).await?;
    let mut groups: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    let mut broken: Vec<String> = Vec::new();
    for line in text.lines() {
        // 加载不了的文件，结尾的小结里一行一个：“ERROR 文件 - 原因”
        if let Some(file) = line.strip_prefix("ERROR ").and_then(|l| l.split(" - ").next()).map(str::trim).filter(|f| f.ends_with(".py")) {
            broken.push(file.into());
            continue;
        }
        let Some((file, name)) = line.split_once("::").filter(|(f, _)| f.ends_with(".py") && !f.contains(' ')) else { continue };
        // 同一条的几组参数合成一条
        let name = base(name).to_string();
        let tests = groups.entry((String::new(), file.into())).or_default();
        if !tests.contains(&name) {
            tests.push(name);
        }
    }
    if groups.is_empty() {
        bail!("一个测试都没列出来。输出末尾：\n{}", crate::implement::tail(&text));
    }
    if !ok && broken.is_empty() {
        bail!("列测试的命令没有正常结束，可能没列全。输出末尾：\n{}", crate::implement::tail(&text));
    }
    Ok(Found { listed: listed(groups), broken })
}

async fn vitest_list(suite: &Suite, dir: &Path, envs: &Envs) -> Result<Vec<Listed>> {
    let mut argv = program(suite, dir)?;
    argv.push("list".into());
    let mut help = argv.clone();
    help.push("--help".into());
    // 新版默认只看源码，一条测试带几组参数的列不全；旧版没有这个选项，写了会报错
    if output(dir, &help, envs).await?.1.contains("--staticParse") {
        argv.push("--no-static-parse".into());
    }
    let report = report_file();
    argv.push(format!("--json={}", report.display()));
    argv.extend(suite.args.iter().cloned());
    let (ok, text) = output(dir, &argv, envs).await?;
    let found: Option<Vec<Value>> = std::fs::read_to_string(&report).ok().and_then(|t| serde_json::from_str(&t).ok());
    let _ = std::fs::remove_file(&report);
    // 有文件加载不了时没有正常结束，列的不全
    let found = found.filter(|_| ok).with_context(|| format!("列不出测试。输出末尾：\n{}", crate::implement::tail(&text)))?;
    let mut groups: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for t in &found {
        let (Some(file), Some(name)) = (t["file"].as_str(), t["name"].as_str()) else { continue };
        let tests = groups.entry((String::new(), inside(dir, file))).or_default();
        if !tests.iter().any(|t| t == name) {
            tests.push(name.into());
        }
    }
    Ok(listed(groups))
}

/// 报告里是绝对路径，换成相对测试目录的。
fn inside(dir: &Path, file: &str) -> String {
    let real = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let path = Path::new(file);
    path.strip_prefix(&real).or_else(|_| path.strip_prefix(dir)).unwrap_or(path).to_string_lossy().into_owned()
}

/// 名字是“外层 > 里层 > 测试”。不同版本用空格或 > 连起来再匹配，两种都认。
fn vitest_pattern(name: &str) -> String {
    name.split(" > ").map(escaped).collect::<Vec<_>>().join("( > | )")
}

async fn declared_list(suite: &Suite, dir: &Path, envs: &Envs) -> Result<Vec<Listed>> {
    let listing = suite.list.as_ref().context("清单里没有写怎么列出测试")?;
    let (ok, text) = output(dir, &listing.command, envs).await?;
    let rule = Reading { pattern: listing.pattern.clone(), ..Default::default() };
    let mut groups: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for t in report::text(&rule, &text).await? {
        groups.entry((String::new(), t.group)).or_default().push(t.name);
    }
    if groups.is_empty() {
        bail!("一个测试都没列出来（命令{}）。输出末尾：\n{}", if ok { "正常结束" } else { "没有正常结束" }, crate::implement::tail(&text));
    }
    Ok(listed(groups))
}

/// 要跑哪几次。跑整个模块时每个目标一次，这样才知道同名的测试各是哪个目标的。
pub fn plan(suite: &Suite, known: &[Listed], job: &Job) -> Result<Vec<Step>> {
    let step = |group: &str, names: &[String]| Step { module: job.module.clone(), group: group.into(), names: names.to_vec() };
    let steps: Vec<Step> = if !job.groups.is_empty() {
        // 清单里写的命令一次只能指一条；内置的可以一次带几条
        let single = suite.framework.is_empty();
        job.groups.iter().flat_map(|(g, names)| if single && !names.is_empty() { names.chunks(1).map(|n| step(g, n)).collect() } else { vec![step(g, names)] }).collect()
    } else if suite.framework == "vitest" && suite.exclude.is_empty() {
        // 启动一次就能跑完全部文件；有要跳过的才一个文件一个文件地跑
        vec![step("", &[])]
    } else {
        known.iter().filter(|l| l.module == job.module && !whole_group_excluded(suite, &l.group)).map(|l| step(&l.group, &[])).collect()
    };
    if steps.is_empty() {
        bail!("没有找到要跑的测试");
    }
    Ok(steps)
}

pub fn command(suite: &Suite, dir: &Path, step: &Step, report: &Path) -> Result<Vec<String>> {
    let mut argv = if suite.framework.is_empty() { Vec::new() } else { program(suite, dir)? };
    let Step { module, group, names } = step;
    let any = |f: fn(&str) -> String| names.iter().map(|n| f(n)).collect::<Vec<_>>().join("|");
    let skip = if names.is_empty() { excluded(suite, group) } else { Vec::new() };
    match suite.framework.as_str() {
        "cargo" => {
            argv.extend(words(&["test", "-p", module]));
            match group.split_once(':') {
                Some(("bin", target)) => argv.extend(words(&["--bin", target])),
                Some(("test", target)) => argv.extend(words(&["--test", target])),
                _ => argv.push("--lib".into()),
            }
            argv.extend(suite.args.iter().cloned());
            argv.push("--".into());
            if !names.is_empty() {
                // 指名跑标了 ignore 的，也照跑
                argv.push("--exact".into());
                argv.extend(names.iter().cloned());
                argv.push("--include-ignored".into());
            } else if !skip.is_empty() {
                argv.push("--exact".into());
                argv.extend(skip.iter().flat_map(|n| words(&["--skip", n])));
            }
        }
        "go" => {
            // -count=1：不用上次的缓存结果
            argv.extend(words(&["test", "-json", "-count=1"]));
            if !names.is_empty() {
                argv.extend(["-run".into(), format!("^({})$", any(escaped))]);
            } else if !skip.is_empty() {
                argv.extend(["-skip".into(), format!("^({})$", skip.iter().map(|n| escaped(n)).collect::<Vec<_>>().join("|"))]);
            }
            argv.extend(suite.args.iter().cloned());
            argv.push(group.clone());
        }
        "pytest" => {
            if names.is_empty() {
                argv.push(group.clone());
            }
            argv.extend(names.iter().map(|n| format!("{group}::{n}")));
            argv.extend(skip.iter().flat_map(|n| ["--deselect".to_string(), format!("{group}::{n}")]));
            argv.push(format!("--junitxml={}", report.display()));
            argv.extend(suite.args.iter().cloned());
        }
        "vitest" => {
            // 默认的输出留着：文件加载不了时，原因只在那里
            argv.extend(words(&["run", "--reporter=default", "--reporter=json"]));
            argv.push(format!("--outputFile.json={}", report.display()));
            argv.extend(suite.args.iter().cloned());
            if !group.is_empty() {
                argv.push(group.clone());
            }
            if !names.is_empty() {
                argv.extend(["-t".into(), format!("^({})$", any(vitest_pattern))]);
            } else if !skip.is_empty() {
                argv.extend(["-t".into(), format!("^(?!({})$)", skip.iter().map(|n| vitest_pattern(n)).collect::<Vec<_>>().join("|"))]);
            }
        }
        _ => {
            let name = names.first().map_or("", |n| n.as_str());
            let template = if name.is_empty() { &suite.group } else { &suite.one };
            if template.is_empty() {
                bail!("“{}”的清单里没有写怎么跑整个文件", suite.name);
            }
            // 每项各自替换，名字里有空格、引号也只是一个参数
            let fill = |a: &String| a.replace("{group}", group).replace("{name_re}", &escaped(name)).replace("{name}", name).replace("{report}", &report.to_string_lossy());
            argv.extend(template.iter().map(fill));
            argv.extend(suite.args.iter().cloned());
        }
    }
    Ok(argv)
}

/// 从输出或报告里认结果；文件和名字与列出来的写法一致。
pub async fn read(suite: &Suite, dir: &Path, step: &Step, text: &str, report: &Path) -> Result<Vec<Seen>> {
    let mut seen = match suite.framework.as_str() {
        "cargo" => cargo_read(text),
        "go" => go_read(text),
        "pytest" => report::junit(report, &Default::default()).await?.into_iter().map(|t| pytest_name(t, &step.group)).collect(),
        "vitest" => vitest_read(dir, report),
        _ => match &suite.results {
            Some(reading) => report::text(reading, text).await?,
            None => report::junit(report, &Default::default()).await?,
        },
    };
    let _ = std::fs::remove_file(report);
    // 指名跑一条时别的不是这次要的
    seen.retain(|t| step.names.is_empty() || step.names.contains(&t.name));
    if suite.framework == "vitest" {
        // 文件参数只要求路径里包含它，别的文件也可能被带上；没选中的、要跳过的会报成“跳过”
        seen.retain(|t| step.group.is_empty() || t.group == step.group);
        seen.retain(|t| !step.names.is_empty() || !excluded(suite, &t.group).contains(&t.name.as_str()));
    } else {
        seen.iter_mut().for_each(|t| t.group = step.group.clone());
    }
    Ok(seen)
}

/// `test 名字 ... ok`；没过的原因在后面的 `---- 名字 stdout ----` 里。
fn cargo_read(text: &str) -> Vec<Seen> {
    let mut found: Vec<Seen> = Vec::new();
    for line in text.lines() {
        let Some((name, result)) = line.strip_prefix("test ").and_then(|l| l.rsplit_once(" ... ")) else { continue };
        let result = if result == "ok" { "passed" } else if result.starts_with("ignored") { "skipped" } else if result.starts_with("FAILED") { "failed" } else { continue };
        found.push(Seen { group: String::new(), name: name.trim_end_matches(" - should panic").into(), result: result.into(), ms: 0, message: String::new() });
    }
    for t in found.iter_mut().filter(|t| t.result == "failed") {
        let head = format!("---- {} stdout ----", t.name);
        if let Some((_, rest)) = text.split_once(&head) {
            let end = [rest.find("\n---- "), rest.find("\nfailures:")].into_iter().flatten().min().unwrap_or(rest.len());
            t.message = rest[..end].trim().chars().take(4000).collect();
        }
    }
    found
}

/// `go test -json` 的事件；子测试（名字带 /）算在它所属的那条里。
fn go_read(text: &str) -> Vec<Seen> {
    let mut found: Vec<Seen> = Vec::new();
    let mut said: BTreeMap<String, String> = BTreeMap::new();
    for e in text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        let Some(test) = e["Test"].as_str() else { continue };
        let name = test.split('/').next().unwrap_or(test).to_string();
        match e["Action"].as_str() {
            Some("output") => {
                let line = e["Output"].as_str().unwrap_or_default();
                if !line.trim_start().starts_with("=== ") {
                    said.entry(name).or_default().push_str(line);
                }
            }
            Some(action @ ("pass" | "fail" | "skip")) if !test.contains('/') => {
                let result = match action { "pass" => "passed", "skip" => "skipped", _ => "failed" };
                let ms = (e["Elapsed"].as_f64().unwrap_or(0.0) * 1000.0) as u64;
                let message = if action == "fail" { said.remove(&name).unwrap_or_default().trim().chars().take(4000).collect() } else { String::new() };
                found.push(Seen { group: String::new(), name, result: result.into(), ms, message });
            }
            _ => {}
        }
    }
    found
}

/// Vitest 的 JSON 报告。没写出来（启动不了）就是一条都没有。
fn vitest_read(dir: &Path, report: &Path) -> Vec<Seen> {
    let found: Value = std::fs::read_to_string(report).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let mut seen = Vec::new();
    for file in found["testResults"].as_array().into_iter().flatten() {
        let group = inside(dir, file["name"].as_str().unwrap_or_default());
        for t in file["assertionResults"].as_array().into_iter().flatten() {
            let texts = |k: &str| t[k].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect::<Vec<_>>();
            let mut name = texts("ancestorTitles");
            name.push(t["title"].as_str().unwrap_or_default().into());
            let result = match t["status"].as_str() { Some("passed") => "passed", Some("failed") => "failed", _ => "skipped" };
            let message = texts("failureMessages").join("\n").chars().take(4000).collect();
            seen.push(Seen { group: group.clone(), name: name.join(" > "), result: result.into(), ms: t["duration"].as_f64().unwrap_or(0.0) as u64, message });
        }
    }
    seen
}

/// 报告里是 `tests.test_a.TestK` + `test_many[1]`，列出来的是 `TestK::test_many`。
fn pytest_name(mut t: Seen, file: &str) -> Seen {
    let module = file.trim_end_matches(".py").replace('/', ".");
    let stem = module.rsplit('.').next().unwrap_or(&module).to_string();
    let class = match t.group.strip_prefix(&module) {
        Some(rest) => rest.trim_start_matches('.').to_string(),
        // 报告的根目录和这里不同时，从文件名后面截
        None => t.group.split('.').skip_while(|p| *p != stem).skip(1).collect::<Vec<_>>().join("."),
    };
    let name = base(&t.name).to_string();
    t.name = if class.is_empty() { name } else { format!("{}::{name}", class.replace('.', "::")) };
    t
}

/// 报告写到哪；每次一个新文件。
pub fn report_file() -> PathBuf {
    std::env::temp_dir().join(format!("crewforge-{}.xml", uuid::Uuid::new_v4()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_file_or_package_that_does_not_build_is_reported_not_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let fake = |framework: &str, says: &str| Suite {
            framework: framework.into(),
            program: words(&["sh", "-c", &format!("cat <<'EOF'\n{says}\nEOF\nexit 1"), "x"]),
            ..Default::default()
        };
        let go = r#"{"ImportPath":"d/b [d/b.test]","Action":"build-fail"}
{"Action":"output","Package":"d/a","Output":"TestA\n"}
{"Action":"pass","Package":"d/a"}
{"Action":"fail","Package":"d/b","FailedBuild":"d/b [d/b.test]"}"#;
        let found = list(&fake("go", go), dir.path(), &[]).await.unwrap();
        assert_eq!((found.listed.len(), found.listed[0].group.as_str(), found.broken), (1, "d/a", vec!["d/b".to_string()]));
        let py = "t/test_a.py::test_x\n\n=== short test summary info ===\nERROR t/test_b.py - ImportError: x\n!!! Interrupted: 1 error during collection !!!";
        let found = list(&fake("pytest", py), dir.path(), &[]).await.unwrap();
        assert_eq!((found.listed.len(), found.broken), (1, vec!["t/test_b.py".to_string()]));
        let e = list(&fake("pytest", "t/test_a.py::test_x"), dir.path(), &[]).await.unwrap_err().to_string();
        assert!(e.contains("没有正常结束"), "{e}");
    }

    #[test]
    fn cargo_go_and_pytest_output_is_understood() {
        let t = cargo_read("running 4 tests\ntest a::ok ... ok\ntest a::later ... ignored, 太慢\ntest a::boom - should panic ... ok\ntest a::bad ... FAILED\n\nfailures:\n\n---- a::bad stdout ----\nthread 'a::bad' panicked at src/lib.rs:3:\nleft: 1\n\nfailures:\n    a::bad\n");
        assert_eq!(t.iter().map(|t| (t.name.as_str(), t.result.as_str())).collect::<Vec<_>>(), [("a::ok", "passed"), ("a::later", "skipped"), ("a::boom", "passed"), ("a::bad", "failed")]);
        assert!(t[3].message.contains("left: 1") && !t[3].message.contains("failures"));

        let t = go_read("{\"Action\":\"output\",\"Test\":\"TestA\",\"Output\":\"=== RUN   TestA\\n\"}\n{\"Action\":\"output\",\"Test\":\"TestA/x\",\"Output\":\"    a_test.go:3: want 1\\n\"}\n{\"Action\":\"fail\",\"Test\":\"TestA/x\",\"Elapsed\":0}\n{\"Action\":\"fail\",\"Test\":\"TestA\",\"Elapsed\":0.25}\n不是 json\n");
        assert_eq!(t, [Seen { group: String::new(), name: "TestA".into(), result: "failed".into(), ms: 250, message: "a_test.go:3: want 1".into() }]);

        let seen = |group: &str, name: &str| Seen { group: group.into(), name: name.into(), result: "passed".into(), ms: 0, message: String::new() };
        assert_eq!(pytest_name(seen("tests.test_a", "test_ok"), "tests/test_a.py").name, "test_ok");
        assert_eq!(pytest_name(seen("tests.test_a.TestK", "test_many[1-x]"), "tests/test_a.py").name, "TestK::test_many");
        assert_eq!(pytest_name(seen("test_a.TestK", "test_many"), "tests/test_a.py").name, "TestK::test_many");
    }

    #[test]
    fn commands_carry_names_as_single_arguments() {
        let suite = |framework: &str| Suite { name: "s".into(), framework: framework.into(), dir: ".".into(), exclude: vec!["test:it#slow one".into(), "demo/x#TestSlow".into(), "t/a.py#TestK::x".into()], ..Default::default() };
        let r = Path::new("/r.xml");
        let step = |m: &str, g: &str, n: &str| Step { module: m.into(), group: g.into(), names: n.split(',').filter(|n| !n.is_empty()).map(str::to_string).collect() };
        let c = |f: &str, m: &str, g: &str, n: &str| command(&suite(f), Path::new("/p"), &step(m, g, n), r).unwrap().join(" ");
        assert_eq!(c("cargo", "a", "lib", "tests::ok"), "cargo test -p a --lib -- --exact tests::ok --include-ignored");
        assert_eq!(c("cargo", "a", "test:it", ""), "cargo test -p a --test it -- --exact --skip slow one");
        assert_eq!(c("go", "", "demo/x", "TestA"), "go test -json -count=1 -run ^(TestA)$ demo/x");
        // 一次带几条
        assert_eq!(c("go", "", "demo/x", "TestA,TestB"), "go test -json -count=1 -run ^(TestA|TestB)$ demo/x");
        assert_eq!(c("cargo", "a", "lib", "a,b"), "cargo test -p a --lib -- --exact a b --include-ignored");
        assert_eq!(c("pytest", "", "t/a.py", "x,y"), "python3 -m pytest t/a.py::x t/a.py::y --junitxml=/r.xml");
        assert_eq!(c("go", "", "demo/x", ""), "go test -json -count=1 -skip ^(TestSlow)$ demo/x");
        assert_eq!(c("pytest", "", "t/a.py", "TestK::x"), "python3 -m pytest t/a.py::TestK::x --junitxml=/r.xml");
        assert_eq!(c("pytest", "", "t/a.py", ""), "python3 -m pytest t/a.py --deselect t/a.py::TestK::x --junitxml=/r.xml");
        let own = Suite { program: words(&["uv", "run", "pytest"]), ..suite("pytest") };
        assert!(command(&own, Path::new("/p"), &step("", "t/a.py", "x"), r).unwrap().join(" ").starts_with("uv run pytest t/a.py::x"));
        let node = Suite { one: words(&["node", "--test-name-pattern=^{name_re}$", "{group}", "{name}"]), ..Default::default() };
        assert_eq!(command(&node, Path::new("/p"), &step("", "a.js", "adds (a + b)?"), r).unwrap(), ["node", r"--test-name-pattern=^adds \(a \+ b\)\?$", "a.js", "adds (a + b)?"]);
    }
}
