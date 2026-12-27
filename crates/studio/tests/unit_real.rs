//! 用真实的测试框架验证内置配方和清单写法：列出、单独跑、同名不混、认出失败和跳过、跑不存在的不算通过。
//! 本机没有的工具跳过并说明。只用标准库，不联网。

use crewforge_engine::provider::claude::AgentEvent;
use crewforge_store::app::{AppData, Project};
use crewforge_studio::flow::Observer;
use crewforge_studio::role::Role;
use crewforge_studio::unit::{self, Pick};
use std::path::Path;
use std::process::Command;

struct Quiet;
impl Observer for Quiet {
    fn event(&self, _: Role, _: &AgentEvent) {}
    fn changed(&self) {}
}

struct Fixture {
    _tmp: tempfile::TempDir,
    app: AppData,
    project: Project,
}

fn has(tool: &str, args: &[&str]) -> bool {
    let found = Command::new(tool).args(args).output().is_ok_and(|o| o.status.success());
    if !found {
        eprintln!("本机没有 {tool} {}，跳过", args.join(" "));
    }
    found
}

fn git(dir: &Path, args: &[&str]) {
    assert!(Command::new("git").current_dir(dir).args(args).status().unwrap().success());
}

/// 建一个项目，写好文件和清单。
fn fixture(files: &[(&str, &str)], suite: serde_json::Value) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = AppData::open(tmp.path().join("data")).unwrap();
    let company = app.create_company("公司", "").unwrap();
    let project = app.create_project(&company.id, "例子", "x", &tmp.path().join("p")).unwrap();
    let manifest = serde_json::json!({"suites": [suite]}).to_string();
    for (path, text) in files.iter().copied().chain([("unit-tests.json", manifest.as_str()), (".gitignore", "target/\n__pycache__/\nCargo.lock\n")]) {
        let path = project.path.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    git(&project.path, &["add", "-A"]);
    Fixture { _tmp: tmp, app, project }
}

impl Fixture {
    /// 列出来的：模块 / 文件 / 测试。
    async fn listed(&self) -> Vec<String> {
        let first = unit::view(&self.app, &self.project).await.unwrap();
        assert!(first.suites[0].listing && first.suites[0].modules.is_empty(), "第一次先不等，后台列");
        assert!(unit::refresh(&self.app, &self.project, "").await.unwrap());
        let view = unit::view(&self.app, &self.project).await.unwrap();
        let s = &view.suites[0];
        assert!(!s.listing && s.error.is_empty(), "{}", s.error);
        s.modules.iter().flat_map(|m| m.groups.iter().flat_map(move |g| g.tests.iter().map(move |t| format!("{} / {} / {}", m.module, g.group, t.name)))).collect()
    }

    async fn run(&mut self, module: &str, group: &str, name: &str) -> String {
        let pick = Pick { suite: "测".into(), module: module.into(), group: group.into(), name: name.into(), ..Default::default() };
        let _ = unit::run(&mut self.app, &self.project, &pick, &Quiet).await;
        unit::view(&self.app, &self.project).await.unwrap().last.unwrap().summary
    }

    async fn message(&self, name: &str) -> String {
        let view = unit::view(&self.app, &self.project).await.unwrap();
        view.suites.iter().flat_map(|s| &s.modules).flat_map(|m| &m.groups).flat_map(|g| &g.tests).find(|t| t.name == name).unwrap().message.clone()
    }
}

#[tokio::test]
async fn cargo_workspaces_keep_same_named_tests_apart() {
    let lib = "pub fn f() -> i32 { 1 }\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn same() { assert_eq!(super::f(), 1); }\n    #[test]\n    fn wrong() { assert_eq!(super::f(), 2); }\n    #[test]\n    #[ignore]\n    fn later() {}\n    #[test]\n    #[should_panic]\n    fn boom() { panic!() }\n}\n";
    let package = |n: &str| format!("[package]\nname = \"{n}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    let mut f = fixture(
        &[
            ("Cargo.toml", "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n"),
            ("a/Cargo.toml", &package("a")), ("a/src/lib.rs", lib), ("a/tests/it.rs", "#[test]\nfn outside() {}\n"),
            ("b/Cargo.toml", &package("b")), ("b/src/lib.rs", "#[cfg(test)]\nmod tests {\n    #[test]\n    fn same() { panic!(\"b 的没过\") }\n}\n"),
        ],
        serde_json::json!({"name": "测", "framework": "cargo", "args": ["--offline"]}),
    );
    assert_eq!(f.listed().await, ["a / lib / tests::boom", "a / lib / tests::later", "a / lib / tests::same", "a / lib / tests::wrong", "a / test:it / outside", "b / lib / tests::same"]);
    assert_eq!(f.run("a", "lib", "tests::same").await, "lib#tests::same：通过 1，失败 0");
    assert_eq!(f.run("b", "lib", "tests::same").await, "lib#tests::same：通过 0，失败 1");
    assert_eq!(f.run("a", "lib", "tests::boom").await, "lib#tests::boom：通过 1，失败 0");
    assert_eq!(f.run("a", "", "").await, "a：通过 3，失败 1，跳过 1", "整个模块含 tests/ 下的");
    assert!(f.message("tests::wrong").await.contains("left: 1"), "{}", f.message("tests::wrong").await);
    assert!(f.run("a", "lib", "tests::nope").await.contains("一条都没跑到"));

    // 改到一半编译不过：列表留着上次的，写明没更新成；跑起来说清楚，不算通过
    std::fs::write(f.project.path.join("b/src/lib.rs"), "fn broken( {\n").unwrap();
    unit::refresh(&f.app, &f.project, "").await.unwrap();
    let view = unit::view(&f.app, &f.project).await.unwrap();
    assert!(view.suites[0].modules.len() == 2 && view.suites[0].error.contains("列表没更新成"), "{}", view.suites[0].error);
    assert!(f.run("b", "lib", "tests::same").await.contains("编译没通过"));
}

#[tokio::test]
async fn go_packages_and_subtests() {
    if !has("go", &["version"]) {
        return;
    }
    let mut f = fixture(
        &[
            ("go.mod", "module demo\n\ngo 1.20\n"),
            ("x/x_test.go", "package x\nimport \"testing\"\nfunc TestSame(t *testing.T) {}\nfunc TestSameLonger(t *testing.T) { t.Fatal(\"want 1\") }\nfunc TestTable(t *testing.T) { t.Run(\"one case\", func(t *testing.T) { t.Error(\"case one\") }) }\n"),
            ("y/y_test.go", "package y\nimport \"testing\"\nfunc TestSame(t *testing.T) { t.Skip(\"later\") }\n"),
        ],
        serde_json::json!({"name": "测", "framework": "go"}),
    );
    assert_eq!(f.listed().await, [" / demo/x / TestSame", " / demo/x / TestSameLonger", " / demo/x / TestTable", " / demo/y / TestSame"]);
    assert_eq!(f.run("", "demo/x", "TestSame").await, "x#TestSame：通过 1，失败 0", "名字是别人前缀的也只跑它");
    assert_eq!(f.run("", "demo/y", "TestSame").await, "y#TestSame：通过 0，失败 0，跳过 1");
    assert_eq!(f.run("", "demo/x", "").await, "x：通过 1，失败 2", "子测试算在所属的那条里");
    assert!(f.message("TestTable").await.contains("case one"));
    assert!(f.run("", "demo/x", "TestNope").await.contains("一条都没跑到"));
}

#[tokio::test]
async fn pytest_classes_and_parameters() {
    if !has("python3", &["-m", "pytest", "--version"]) {
        return;
    }
    let mut f = fixture(
        &[("pytest.ini", "[pytest]\n"), ("tests/test_a.py", "import pytest\n\ndef test_ok():\n    pass\n\ndef test_wrong():\n    assert 1 == 2\n\n@pytest.mark.skip\ndef test_later():\n    pass\n\nclass TestK:\n    @pytest.mark.parametrize('n', [1, 0])\n    def test_many(self, n):\n        assert n\n")],
        serde_json::json!({"name": "测", "framework": "pytest"}),
    );
    assert_eq!(f.listed().await, [" / tests/test_a.py / test_ok", " / tests/test_a.py / test_wrong", " / tests/test_a.py / test_later", " / tests/test_a.py / TestK::test_many"]);
    assert_eq!(f.run("", "tests/test_a.py", "test_ok").await, "test_a.py#test_ok：通过 1，失败 0");
    assert_eq!(f.run("", "tests/test_a.py", "TestK::test_many").await, "test_a.py#TestK::test_many：通过 0，失败 1", "几组参数合成一条，有一组没过就算没过");
    assert_eq!(f.run("", "tests/test_a.py", "").await, "test_a.py：通过 1，失败 2，跳过 1");
    assert!(f.run("", "tests/test_a.py", "test_nope").await.contains("没跑起来"));
}

/// 没有内置配方的真实框架只靠清单：Node 自带的测试，名字里有正则的特殊字符。
#[tokio::test]
async fn node_test_runner_from_the_manifest() {
    if !has("node", &["--test", "--test-reporter=junit", "--version"]) {
        return;
    }
    let mut f = fixture(
        &[("a.test.js", "const test = require('node:test');\nconst assert = require('node:assert');\ntest('adds (a + b)?', () => {});\ntest('adds', () => assert.equal(1, 2));\n")],
        serde_json::json!({
            "name": "测", "list": {"command": ["sh", "-c", "grep -HoE \"^test\\('[^']+'\" *.test.js"], "pattern": "^(?P<group>[^:]+):test\\('(?P<name>[^']+)'$"},
            "one": ["node", "--test", "--test-reporter=junit", "--test-reporter-destination={report}", "--test-name-pattern=^{name_re}$", "{group}"],
            "group": ["node", "--test", "--test-reporter=junit", "--test-reporter-destination={report}", "{group}"]
        }),
    );
    assert_eq!(f.listed().await, [" / a.test.js / adds (a + b)?", " / a.test.js / adds"]);
    assert_eq!(f.run("", "a.test.js", "adds (a + b)?").await, "a.test.js#adds (a + b)?：通过 1，失败 0");
    assert_eq!(f.run("", "a.test.js", "").await, "a.test.js：通过 1，失败 1");
}
